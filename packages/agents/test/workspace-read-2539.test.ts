/**
 * Reading one file of a run's workspace, contained in it (#2539), the same set over every way there
 * is: this machine, this machine as macOS does it, an SSH host's `python3` helper, SFTP against the
 * local server fixture, and a real sshd where there is one. Real files, links, FIFOs and devices;
 * a race is made to happen by acting inside the open.
 */
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { realpathSync } from "node:fs";
import {
  link,
  mkdir,
  mkdtemp,
  open,
  readFile,
  rename,
  rm,
  symlink,
  truncate,
  unlink,
  utimes,
  writeFile,
} from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { HostSpecSchema } from "@orrery/core";
import {
  copyWorkspaceFile,
  localFileSystem,
  posixWorkspacePath,
  SshHost,
  windowsWorkspacePath,
  type SshHostOptions,
  type WorkspaceCopy,
  type WorkspaceCopyRequest,
} from "@orrery/agents";
import { loopbackSshd, type LoopbackSshd } from "@orrery/testing/two-daemons";
import { OWNED_FS_HELPER_BOOTSTRAP } from "../src/hosts/ssh-owned-helper-script.js";

const server = fileURLToPath(new URL("./fixtures/fake-sftp-server.ts", import.meta.url));
const MIB = 1_048_576;
let dir: string;
const hosts: SshHost[] = [];

beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-workspace-read-")));
  await mkdir(p("ws", "src"), { recursive: true });
  await mkdir(p("outside"));
  await writeFile(p("ws", "a.txt"), "inside");
  await writeFile(p("ws", "src", "b.txt"), "deeper");
  await writeFile(p("outside", "secret.txt"), "SECRET");
});
afterEach(async () => {
  for (const host of hosts.splice(0)) host.close();
  await rm(dir, { recursive: true, force: true });
});

const p = (...parts: string[]) => join(dir, ...parts);

function sshHost(options: SshHostOptions, spec: Record<string, unknown> = {}): SshHost {
  const host = new SshHost(
    HostSpecSchema.parse({
      id: "remote",
      type: "ssh",
      host: "invalid",
      sshBinary: "orrery-no-such-ssh",
      ...spec,
    }) as never,
    options,
  );
  hosts.push(host);
  return host;
}

const sftpHost = (env: Record<string, string> = {}) =>
  sshHost({
    ownedHelper: false,
    openSftpChannel: () =>
      spawn(process.execPath, ["--import", "tsx", server], {
        stdio: ["pipe", "pipe", "pipe"],
        env: { ...process.env, ...env },
      }),
  });

/** `before` is Python run first: it may replace `os.open` to act at the moment of an open. */
const helperHost = (before = "") =>
  sshHost({
    sftp: false,
    openOwnedHelper: () =>
      spawn("python3", ["-I", "-u", "-c", `${before}\n${OWNED_FS_HELPER_BOOTSTRAP}`], {
        stdio: ["pipe", "pipe", "pipe"],
      }),
  });

type Copy = (request: WorkspaceCopyRequest, write: (piece: Uint8Array) => Promise<void>) => Promise<WorkspaceCopy>;

interface Way {
  name: string;
  /** Whether what was opened is what was judged. SFTP is best effort and says so. */
  bound: boolean;
  /** A copy for each test, made when it is first needed. */
  copy: () => Copy;
  /** A copy during whose open `from` becomes a link to `to`. */
  swapping?: (from: string, to: string) => Copy;
}

let sshd: LoopbackSshd | undefined;

const python = (() => {
  try {
    execFileSync("python3", ["--version"]);
    return true;
  } catch {
    return false;
  }
})();

const swap = async (from: string, to: string) => {
  await rename(from, `${from}.was`);
  await symlink(to, from);
};
/** The same in the helper, before the open numbered `nth` of those that name a file under the workspace. */
const swapInHelper = (from: string, to: string, flag: string) => `
import os
real_open = os.open
def swapping_open(path, flags, *rest, **more):
    if os.open is swapping_open and ${flag}:
        os.open = real_open
        os.rename(${JSON.stringify(from)}, ${JSON.stringify(`${from}.was`)})
        os.symlink(${JSON.stringify(to)}, ${JSON.stringify(from)})
    return real_open(path, flags, *rest, **more)
os.open = swapping_open
os.supports_dir_fd.add(swapping_open)`;

const ways: Way[] = [
  ...(process.platform === "linux"
    ? [
        {
          name: "this machine",
          bound: true,
          copy: () => localFileSystem.workspace!.copy,
          swapping:
            (from: string, to: string): Copy =>
            (request, write) =>
              copyWorkspaceFile(request, write, { beforeLookup: () => swap(from, to) }),
        },
      ]
    : []),
  {
    name: "this machine, as macOS does it",
    bound: true,
    copy: () => (request, write) => copyWorkspaceFile(request, write, { platform: "darwin" }),
    swapping: (from, to) => (request, write) =>
      copyWorkspaceFile(request, write, { platform: "darwin", beforeLookup: () => swap(from, to) }),
  },
  ...(python && process.platform === "linux"
    ? [
        {
          name: "an SSH host's helper",
          bound: true,
          copy: () => helperHost().fs.workspace!.copy,
          // The lookup from the open folder is the one open that names something in it.
          swapping: (from: string, to: string) =>
            helperHost(swapInHelper(from, to, 'isinstance(path, bytes) and path.count(b"/") > 4')).fs.workspace!.copy,
        },
      ]
    : []),
  {
    name: "SFTP",
    bound: false,
    copy: () => sftpHost().fs.workspace!.copy,
    swapping: (from, to) => sftpHost({ FAKE_SFTP_SWAP: `${from}>${to}` }).fs.workspace!.copy,
  },
];

const request = (path: string, more: Partial<WorkspaceCopyRequest> = {}): WorkspaceCopyRequest => ({
  root: p("ws"),
  rootMayBeLink: false,
  path,
  refuse: [],
  maxBytes: 8 * MIB,
  ...more,
});

async function copied(copy: Copy, what: WorkspaceCopyRequest): Promise<{ result: WorkspaceCopy; text: string }> {
  const pieces: Uint8Array[] = [];
  const result = await copy(what, async (piece) => {
    pieces.push(Buffer.from(piece));
  });
  return { result, text: Buffer.concat(pieces).toString("latin1") };
}

/** Refused, for `reason`, and not a byte given. */
async function expectRefused(copy: Copy, what: WorkspaceCopyRequest, reason: unknown): Promise<void> {
  const { result, text } = await copied(copy, what);
  expect({ path: what.path, ...result }).toEqual({ path: what.path, outcome: "refused", reason });
  expect(text).toBe("");
}

/** What a way must hold to. Also run over a real sshd, below. */
function contained(way: Way): void {
  it("gives a file's exact bytes, by relative and absolute path and through a link that stays inside", async () => {
    const everyByte = Buffer.from(Array.from({ length: 3 * MIB + 17 }, (_, i) => (i * 31) % 256));
    await writeFile(p("ws", "big é.bin"), everyByte);
    await writeFile(p("ws", "empty"), "");
    await symlink("src/b.txt", p("ws", "inner-link"));
    await symlink(p("ws", "src"), p("ws", "inner-dir"));
    const copy = way.copy();
    const { result, text } = await copied(copy, request("big é.bin"));
    expect(result).toMatchObject({ outcome: "copied", size: everyByte.length, path: "big é.bin", bound: way.bound });
    expect(createHash("sha256").update(text, "latin1").digest("hex")).toBe(
      createHash("sha256").update(everyByte).digest("hex"),
    );
    for (const [path, at, content] of [
      ["a.txt", "a.txt", "inside"],
      ["./src/../a.txt", "a.txt", "inside"],
      [p("ws", "src", "b.txt"), "src/b.txt", "deeper"],
      ["inner-link", "src/b.txt", "deeper"],
      ["inner-dir/b.txt", "src/b.txt", "deeper"],
      ["empty", "empty", ""],
    ] as const) {
      const got = await copied(copy, request(path));
      expect({ asked: path, ...got.result }).toMatchObject({
        asked: path,
        outcome: "copied",
        path: at,
        size: content.length,
      });
      expect(got.text).toBe(content);
    }
  });

  it("refuses what is outside, whether or not it exists, and never opens it", async () => {
    await symlink(p("outside", "secret.txt"), p("ws", "link"));
    await symlink("../outside/secret.txt", p("ws", "relative-link"));
    await symlink(p("outside", "nothing"), p("ws", "dangling"));
    await symlink(p("outside"), p("ws", "out"));
    await symlink("link", p("ws", "chain"));
    await symlink("/dev/zero", p("ws", "device"));
    await symlink("/", p("ws", "everything"));
    await writeFile(p("ws-other"), "SECRET");
    const copy = way.copy();
    for (const path of [
      "../outside/secret.txt",
      "../outside/nothing",
      "src/../../outside/secret.txt",
      "../ws-other",
      "..",
      p("outside", "secret.txt"),
      p("outside", "nothing"),
      p("ws-other"),
      `${p("ws")}/../outside/secret.txt`,
      "/etc/passwd",
      "/no/such/file",
      "link",
      "relative-link",
      "dangling",
      "out/secret.txt",
      "out/nothing",
      "chain",
      "device",
      `everything${p("outside", "secret.txt")}`,
    ]) {
      const { result, text } = await copied(copy, request(path));
      expect({ path, outcome: result.outcome, text }).toEqual({ path, outcome: "refused", text: "" });
      // `out/nothing` and `dangling` are not there, and what is not there is not said to be outside.
      if (!/dangling|nothing/.test(path)) expect({ path, ...result }).toMatchObject({ reason: "outside" });
    }
  });

  it("refuses a folder, a FIFO, a socket and a device without waiting on one", async (context) => {
    execFileSync("mkfifo", [p("ws", "fifo")]);
    const socket = createServer().listen(p("ws", "socket"));
    await new Promise((resolve) => socket.once("listening", resolve));
    try {
      const copy = way.copy();
      for (const path of ["src", ".", "fifo", "socket"]) {
        const { result } = await copied(copy, request(path));
        expect({ path, outcome: result.outcome }).toEqual({ path, outcome: "refused" });
      }
      await expectRefused(copy, request("nothing"), "missing");
      await expectRefused(copy, request("a.txt/below"), "missing");
      try {
        execFileSync("mknod", [p("ws", "zero"), "c", "1", "5"], { stdio: "ignore" });
      } catch {
        return context.skip("this account cannot make a device");
      }
      await expectRefused(copy, request("zero"), "not-a-file");
    } finally {
      socket.close();
    }
  });

  it("refuses the locations it is told to, in the workspace and through links", async () => {
    await mkdir(p("ws", "auth"));
    await mkdir(p("ws", ".orrery", "runs"), { recursive: true });
    await writeFile(p("ws", "auth", "credentials.json"), "SECRET");
    await writeFile(p("ws", ".orrery", "runs", "log"), "SECRET");
    await writeFile(p("ws", "orrery.config.yaml"), "SECRET");
    await writeFile(p("ws", "orrery.config.yaml.123.tmp"), "SECRET");
    await writeFile(p("ws", "orrery.config.yaml.md"), "a note");
    await symlink("auth/credentials.json", p("ws", "to-auth"));
    await symlink(".orrery", p("ws", "to-store"));
    await symlink("orrery.config.yaml", p("ws", "to-config"));
    // Named through a link of its own: the location is what it leads to.
    await symlink(p("ws"), p("config-dir"));
    const refuse = ["auth", ".orrery", "orrery.config.yaml", "orrery.permissions.json"].map((name) =>
      p("config-dir", name),
    );
    const copy = way.copy();
    for (const path of [
      "auth/credentials.json",
      ".orrery/runs/log",
      "orrery.config.yaml",
      "orrery.config.yaml.123.tmp",
      "to-auth",
      "to-store/runs/log",
      "to-config",
    ])
      await expectRefused(copy, request(path, { refuse }), "protected");
    expect((await copied(copy, request("orrery.config.yaml.md", { refuse }))).text).toBe("a note");
    expect((await copied(copy, request("a.txt", { refuse }))).text).toBe("inside");
  });

  it("answers `gone` for every path once the workspace is not there, and for a link in its place", async () => {
    const copy = way.copy();
    for (const root of [p("nowhere"), p("ws", "a.txt")])
      for (const path of ["a.txt", "nothing", "../outside/secret.txt", "/etc/passwd"])
        expect((await copied(copy, request(path, { root }))).result).toEqual({ outcome: "gone" });
    await symlink(p("ws"), p("linked"));
    expect((await copied(copy, request("a.txt", { root: p("linked") }))).result).toEqual({ outcome: "gone" });
    // A folder a person configured may be a link, and what it leads to is then the workspace.
    const chosen = { root: p("linked"), rootMayBeLink: true };
    expect((await copied(copy, request("a.txt", chosen))).text).toBe("inside");
    expect((await copied(copy, request(p("linked", "a.txt"), chosen))).text).toBe("inside");
    expect((await copied(copy, request(p("ws", "a.txt"), chosen))).text).toBe("inside");
    await expectRefused(copy, request(p("outside", "secret.txt"), chosen), "outside");
  });

  it("says `changed` when the file is rewritten, cut or grown while it is copied", async () => {
    const copy = way.copy();
    const file = p("ws", "busy.bin");
    for (const change of [
      // In place and of the same size, which a size does not show.
      async () => {
        const handle = await open(file, "r+");
        await handle.write(Buffer.alloc(3 * MIB, "B"), 0, 3 * MIB, 0);
        await handle.close();
      },
      () => truncate(file, MIB),
      () => writeFile(file, "C", { flag: "a" }),
    ]) {
      await writeFile(file, Buffer.alloc(3 * MIB, "A"));
      let pieces = 0;
      const result = await copy(request("busy.bin"), async () => {
        if (++pieces === 1) await change();
      });
      expect(result).toEqual({ outcome: "changed" });
    }
    // One put in its place is another file: the open one is still whole, and is one version.
    await writeFile(file, Buffer.alloc(3 * MIB, "A"));
    await writeFile(p("ws", "next"), Buffer.alloc(3 * MIB, "B"));
    const seen = new Set<string>();
    let pieces = 0;
    const result = await copy(request("busy.bin"), async (piece) => {
      seen.add(Buffer.from(piece).toString("latin1", 0, 1));
      if (++pieces === 1) await rename(p("ws", "next"), file);
    });
    expect([result.outcome, [...seen]]).toEqual(result.outcome === "copied" ? ["copied", ["A"]] : ["changed", ["A"]]);
  });

  it("does not copy a file over the limit", async () => {
    await writeFile(p("ws", "large"), Buffer.alloc(1001));
    const copy = way.copy();
    const { result, text } = await copied(copy, request("large", { maxBytes: 1000 }));
    expect(result).toEqual({ outcome: "tooLarge", size: 1001 });
    expect(text).toBe("");
    expect((await copied(copy, request("large", { maxBytes: 1001 }))).result).toMatchObject({ outcome: "copied" });
  });

  it("passes on what its caller could not do with a piece", async () => {
    const full = new Error("no room");
    await expect(way.copy()(request("a.txt"), () => Promise.reject(full))).rejects.toBe(full);
  });
}

describe.skipIf(process.platform === "win32").each(ways)("a workspace file over $name", (way) => {
  contained(way);

  it("refuses a file or a folder swapped for a link out while it is opened", async () => {
    const file = way.swapping!(p("ws", "a.txt"), p("outside", "secret.txt"));
    const { result, text } = await copied(file, request("a.txt"));
    expect({ outcome: result.outcome, text }).toEqual({ outcome: "refused", text: "" });
    await writeFile(p("outside", "b.txt"), "SECRET");
    const folder = way.swapping!(p("ws", "src"), p("outside"));
    const second = await copied(folder, request("src/b.txt"));
    expect({ outcome: second.result.outcome, text: second.text }).toEqual({ outcome: "refused", text: "" });
  });

  if (way.bound) {
    it("refuses a hard link to a protected file, and to a file in a protected folder", async () => {
      await mkdir(p("store", "runs", "deep"), { recursive: true });
      await writeFile(p("store", "runs", "deep", "log"), "SECRET");
      await writeFile(p("config.yaml"), "SECRET");
      await link(p("store", "runs", "deep", "log"), p("ws", "harmless.txt"));
      await link(p("config.yaml"), p("ws", "notes.txt"));
      await link(p("ws", "a.txt"), p("ws", "twin.txt"));
      const refuse = [p("store"), p("config.yaml")];
      const copy = way.copy();
      await expectRefused(copy, request("harmless.txt", { refuse }), "protected");
      await expectRefused(copy, request("notes.txt", { refuse }), "protected");
      // Two names in the workspace itself are no reason.
      expect((await copied(copy, request("twin.txt", { refuse }))).text).toBe("inside");
    });

    it("copies nothing again while the file is the version it gave, and sees a change that keeps size and time", async () => {
      const copy = way.copy();
      const first = await copied(copy, request("a.txt"));
      const { version: known } = first.result as { version: string };
      expect(known).toMatch(/^\d+:\d+:6:\d+:\d+$/);
      const again = await copied(copy, request("a.txt", { known }));
      expect(again).toEqual({ result: { outcome: "unchanged", path: "a.txt" }, text: "" });
      // Still asked whether it may be read at all.
      await expectRefused(copy, request("a.txt", { known, refuse: [p("ws", "a.txt")] }), "protected");

      const then = new Date("2026-01-01T00:00:00Z");
      await utimes(p("ws", "a.txt"), then, then);
      const dated = (await copied(copy, request("a.txt"))).result as { version: string };
      const handle = await open(p("ws", "a.txt"), "r+");
      await handle.write("INSIDE", 0);
      await handle.close();
      await utimes(p("ws", "a.txt"), then, then);
      const changed = await copied(copy, request("a.txt", { known: dated.version }));
      expect(changed.text).toBe("INSIDE");
      expect(changed.result).toMatchObject({ outcome: "copied" });
    });
  }
});

describe.runIf(process.platform === "linux")("a workspace file on Linux", () => {
  const copy = localFileSystem.workspace!.copy;

  it("never opens what a link leads to outside: a FIFO's writer there is not let through", async () => {
    execFileSync("mkfifo", [p("outside", "fifo")]);
    await symlink(p("outside", "fifo"), p("ws", "pipe"));
    const writer = spawn("sh", ["-c", `echo woken > ${p("outside", "fifo")}`]);
    const ended = new Promise((resolve) => writer.once("exit", resolve));
    await new Promise((resolve) => setTimeout(resolve, 200));
    for (let i = 0; i < 20; i++) await expectRefused(copy, request("pipe"), "outside");
    expect(writer.exitCode).toBeNull();
    // It was waiting for a reader all along.
    expect(await readFile(p("outside", "fifo"), "utf8")).toBe("woken\n");
    await ended;
  });

  it("gives the file it found when the name is pointed elsewhere after the lookup", async () => {
    const pieces: Buffer[] = [];
    const result = await copyWorkspaceFile(
      request("a.txt"),
      async (piece) => {
        pieces.push(Buffer.from(piece));
      },
      // The name the kernel gives is then the link's, so the file is no longer shown to be there.
      { found: () => swap(p("ws", "a.txt"), p("outside", "secret.txt")) },
    );
    expect(result).toMatchObject({ outcome: "copied", path: "a.txt.was" });
    expect(Buffer.concat(pieces).toString()).toBe("inside");
  });

  it("refuses a file removed, or moved out, between the lookup and the check", async () => {
    const at = (found: () => Promise<void>) =>
      copyWorkspaceFile(request("a.txt"), () => Promise.reject(new Error("given")), { found });
    expect(await at(() => unlink(p("ws", "a.txt")))).toEqual({ outcome: "refused", reason: "swapped" });
    await writeFile(p("ws", "a.txt"), "inside");
    expect(await at(() => rename(p("ws", "a.txt"), p("outside", "moved")))).toEqual({
      outcome: "refused",
      reason: "outside",
    });
  });

  it("refuses a file with a second name when it cannot look through the whole protected folder", async () => {
    await mkdir(p("store"));
    for (let i = 0; i < 5; i++) await writeFile(p("store", String(i)), "");
    await link(p("ws", "a.txt"), p("ws", "twin.txt"));
    const look = (scanLimit: number, path: string) =>
      copyWorkspaceFile(request(path, { refuse: [p("store")] }), () => Promise.resolve(), { scanLimit });
    expect(await look(4, "a.txt")).toEqual({ outcome: "refused", reason: "protected" });
    expect(await look(5, "a.txt")).toMatchObject({ outcome: "copied" });
    expect(await look(4, "src/b.txt")).toMatchObject({ outcome: "copied" });
  });
});

describe.skipIf(process.platform === "win32")("what is left open over SFTP", () => {
  it("reads what a link led to when it was swapped in and out again within the open, and says it is not bound", async () => {
    const host = sftpHost({
      FAKE_SFTP_SWAP: `${p("ws", "a.txt")}>${p("outside", "secret.txt")}`,
      FAKE_SFTP_SWAP_BACK: "1",
    });
    // The two files are alike in size, mode and second, or the look after the open would tell.
    await writeFile(p("outside", "secret.txt"), "SECRET");
    await writeFile(p("ws", "a.txt"), "inside");
    const now = new Date();
    for (const file of [p("outside", "secret.txt"), p("ws", "a.txt")]) await utimes(file, now, now);
    const { result, text } = await copied(host.fs.workspace!.copy, request("a.txt"));
    expect(result).toEqual({ outcome: "copied", size: 6, path: "a.txt", bound: false });
    expect(text).toBe("SECRET");
  });

  it("does not see a hard link to a protected file", async () => {
    await mkdir(p("store"));
    await writeFile(p("store", "log"), "SECRET");
    await link(p("store", "log"), p("ws", "harmless.txt"));
    const { result } = await copied(sftpHost().fs.workspace!.copy, request("harmless.txt", { refuse: [p("store")] }));
    expect(result).toMatchObject({ outcome: "copied", bound: false });
  });
});

describe("an SSH host", () => {
  it("that has neither python3 nor SFTP says so, the same for every path", async () => {
    const host = sshHost({
      // Each reads what it is first sent before it ends, as the `ssh` it stands for does.
      openOwnedHelper: () => spawn("sh", ["-c", "head -c 9 >/dev/null; exit 127"], { stdio: ["pipe", "pipe", "pipe"] }),
      openSftpChannel: () =>
        spawn("sh", ["-c", "head -c 9 >/dev/null; echo 'subsystem request failed on channel 0' >&2; exit 1"], {
          stdio: ["pipe", "pipe", "pipe"],
        }),
    });
    const answers = await Promise.all(
      ["a.txt", "nothing", "../outside/secret.txt"].map((path) => copied(host.fs.workspace!.copy, request(path))),
    );
    expect(answers[0]!.result).toMatchObject({ outcome: "unsupported" });
    expect(new Set(answers.map((answer) => JSON.stringify(answer))).size).toBe(1);
  });

  it("whose python3 cannot run the helper is read over SFTP", async () => {
    const host = sshHost({
      openOwnedHelper: () =>
        spawn("sh", ["-c", `echo '{"hello": 1, "usable": false}'; cat >/dev/null`], {
          stdio: ["pipe", "pipe", "pipe"],
        }),
      openSftpChannel: () =>
        spawn(process.execPath, ["--import", "tsx", server], { stdio: ["pipe", "pipe", "pipe"], env: process.env }),
    });
    const { result, text } = await copied(host.fs.workspace!.copy, request("a.txt"));
    expect([result, text]).toEqual([{ outcome: "copied", size: 6, path: "a.txt", bound: false }, "inside"]);
  });

  it("that does not answer fails without the path", async () => {
    const host = sshHost({
      openOwnedHelper: () => spawn("sh", ["-c", "head -c 9 >/dev/null; exit 255"], { stdio: ["pipe", "pipe", "pipe"] }),
    });
    const error = await copied(host.fs.workspace!.copy, request("src/b.txt")).catch((e: unknown) => e as Error);
    expect(error).toMatchObject({ code: "AGENT_TRANSPORT", details: { hostId: "remote" } });
    expect((error as Error).message).not.toContain("b.txt");
  });
});

describe("a workspace path", () => {
  it("on Windows is a plain name in a folder of the drive, or refused", () => {
    const root = "C:\\work\\ws";
    for (const [path, name] of [
      ["a.txt", "a.txt"],
      ["src/b.txt", "src\\b.txt"],
      ["src\\..\\a.txt", "a.txt"],
      ["C:\\work\\ws\\src\\b.txt", "src\\b.txt"],
      ["c:/WORK/ws/a.txt", "a.txt"],
      ["console.log", "console.log"],
      ["com10", "com10"],
    ])
      expect(windowsWorkspacePath(root, path!), path).toBe(name);
    for (const path of [
      "..\\x",
      "src/../../x",
      "C:\\work\\other",
      "D:\\work\\ws\\a.txt",
      "C:a.txt",
      "\\work\\ws\\a.txt",
      "\\\\server\\share\\a.txt",
      "//server/share/a.txt",
      "\\\\?\\C:\\work\\ws\\a.txt",
      "\\\\.\\C:\\work\\ws\\a.txt",
      "a.txt:stream",
      "a.txt::$DATA",
      "src:x\\b.txt",
      "con",
      "NUL.txt",
      "src\\aux .log",
      "COM1",
      "lpt\u00b9.txt",
      "conin$",
      "a.txt.",
      "a.txt ",
      "src.\\b.txt",
      "a*.txt",
    ])
      expect(windowsWorkspacePath(root, path), path).toBeUndefined();
  });

  it("elsewhere may hold anything a name may, and never climbs", () => {
    expect(posixWorkspacePath(["/ws"], "..a/b:c\\d")).toBe("..a/b:c\\d");
    expect(posixWorkspacePath(["/link", "/real/ws"], "/real/ws/a")).toBe("a");
    expect(posixWorkspacePath(["/ws"], "/ws")).toBe(".");
    for (const path of ["..", "../ws/a", "a/../../b", "/", "/wsx/a", "/ws/../a"])
      expect(posixWorkspacePath(["/ws"], path), path).toBeUndefined();
  });
});

describe.each([
  ["through its helper", true],
  ["over its SFTP", false],
])("a workspace file over a real sshd, %s", (_, helper) => {
  let host: SshHost;
  beforeAll(async () => {
    sshd = await loopbackSshd({ commands: true, sftp: true });
    if (!sshd) return;
    host = new SshHost(
      HostSpecSchema.parse({
        id: "loopback",
        type: "ssh",
        host: "127.0.0.1",
        user: sshd.user,
        sshArgs: sshd.sshArgs.slice(0, -1),
      }) as never,
      helper ? {} : { ownedHelper: false },
    );
  }, 60_000);
  afterAll(async () => {
    host?.close();
    await sshd?.close();
    sshd = undefined;
  });
  beforeEach((context) => {
    if (!sshd) context.skip("no /usr/sbin/sshd; set ORRERY_REQUIRE_SSHD=1 to require it");
  });
  contained({ name: "sshd", bound: helper, copy: () => host.fs.workspace!.copy });
});
