/**
 * Orrery's own read on the Claude Agent SDK route (#1142): with `claudeCode.read: orrery`, Claude's
 * `Read` is replaced by Orrery's in-process `read_file`, which Orrery decides by its policy and its
 * people, records, and performs itself, bound to the file it decided. Here an MCP client stands in
 * for Claude (an in-memory transport to the in-process server) and the bridge's hook and
 * `canUseTool` play what Claude does before it calls the tool.
 */
import {
  chmod,
  mkdir,
  mkdtemp,
  open as openFile,
  readFile,
  realpath,
  rm,
  symlink,
  truncate,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import { AgentSpecSchema, OrreryError, silentLogger, type PermissionPolicy } from "@orrery/core";
import {
  CLAUDE_ORRERY_READ,
  LocalHost,
  ORRERY_READ_MAX_FILE_BYTES,
  ORRERY_READ_REFUSALS,
  OwnedFsTooLarge,
  bindOwnedFs,
  readBound,
  checkClaudeSdkMcpServers,
  claudeSdkOrreryReadRefusal,
  claudeSdkOrreryServer,
  claudeSdkPermissionBridge,
  numbered,
  openClaudeSdkSession,
  type FsAuthorizationRecord,
} from "../src/index.js";

let dir: string;
let outside: string;
let client: Client | undefined;
beforeEach(async () => {
  dir = await realpath(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-read-")));
  outside = await realpath(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-read-out-")));
  await writeFile(join(dir, "notes.txt"), "one\ntwo\nthree\n");
  await writeFile(join(outside, "secret.txt"), "outside\n");
  await mkdir(join(dir, ".orrery"));
  await writeFile(join(dir, ".orrery", "config.yaml"), "orrery's own\n");
});
afterEach(async () => {
  await client?.close().catch(() => undefined);
  client = undefined;
  await rm(dir, { recursive: true, force: true });
  await rm(outside, { recursive: true, force: true });
});

const allowAll: PermissionPolicy = { default: "allow", rules: [] };
const askReads: PermissionPolicy = { default: "allow", rules: [{ match: { kind: "read" }, decision: "ask" }] };
const denyReads: PermissionPolicy = { default: "allow", rules: [{ match: { kind: "read" }, decision: "deny" }] };

/** Orrery's machine, its bound read wrapped when a test needs a slow one. */
function hostFor(wrap?: (read: () => Promise<string>) => Promise<string>) {
  const local = new LocalHost({ id: "local", type: "local" });
  if (!wrap) return local;
  const bound = local.fs.bound!;
  return {
    fs: { ...local.fs, bound: { ...bound, read: (b: never, o?: never) => wrap(() => bound.read(b, o)) } },
  } as unknown as LocalHost;
}

async function setup(opts: {
  policy: () => PermissionPolicy;
  answer?: string;
  turn?: boolean;
  admitted?: boolean;
  /** No recorder at all: the read must not start. */
  unrecorded?: boolean;
  record?: (r: FsAuthorizationRecord) => Promise<(o: string) => Promise<void>>;
  /** Wraps the bound read of the host (a delayed read). */
  wrapRead?: (read: () => Promise<string>) => Promise<string>;
}) {
  const turnAbort = new AbortController();
  const state = { turn: opts.turn ?? true };
  const asked: string[] = [];
  const decisions: string[] = [];
  const liveTurn = () => (state.turn ? { id: "turn-1", signal: turnAbort.signal } : undefined);
  const bridge = claudeSdkPermissionBridge({
    agent: { id: "claude-sdk" },
    sessionId: "sess_x",
    cwd: dir,
    protectedPaths: { noAccess: [join(dir, ".orrery")], readOnly: [] },
    liveTurn,
    parentOf: () => undefined,
    loadPolicy: () => Promise.resolve(opts.policy()),
    orreryTools: new Set([CLAUDE_ORRERY_READ]),
    onPermission: (info) => decisions.push(info.decision),
    ...(opts.answer
      ? {
          askPermission: (request) => {
            asked.push(request.toolCall.title ?? "");
            return Promise.resolve(opts.answer);
          },
        }
      : {}),
    logger: silentLogger,
  });
  const server = claudeSdkOrreryServer({
    read: {
      roots: [dir],
      protectedPaths: { noAccess: [join(dir, ".orrery")], readOnly: [] },
      host: hostFor(opts.wrapRead),
      admitted: Promise.resolve(opts.admitted ?? true),
      liveTurn,
      authorize: bridge.authorizeRead,
      currentPolicy: bridge.currentPolicy,
      recordFsOperation: opts.unrecorded
        ? undefined
        : (opts.record ?? (() => Promise.resolve(() => Promise.resolve()))),
      onRefused: (info) => decisions.push(info.decision),
      logger: silentLogger,
    },
  });
  const [clientSide, serverSide] = InMemoryTransport.createLinkedPair();
  await server.instance.connect(serverSide);
  client = new Client({ name: "claude-stand-in", version: "0" });
  await client.connect(clientSide);
  const read = async (args: Record<string, unknown>) => {
    const r = (await client!.callTool({
      name: "read_file",
      arguments: args,
      _meta: { "claudecode/toolUseId": "toolu_1" },
    })) as { content: { text: string }[]; isError?: boolean };
    return { text: r.content[0]!.text, isError: r.isError === true };
  };
  return { bridge, state, asked, decisions, read, server };
}

describe("Orrery's read tool on the Claude Agent SDK route (#1142)", () => {
  it("is served in process as `orrery`, with Read's input shape", async () => {
    const { server } = await setup({ policy: () => allowAll });
    expect(server).toMatchObject({ type: "sdk", name: "orrery" });
    const { tools } = await client!.listTools();
    expect(tools.map((t) => t.name)).toEqual(["read_file"]);
    expect(Object.keys((tools[0]!.inputSchema as { properties: object }).properties)).toEqual([
      "file_path",
      "offset",
      "limit",
    ]);
  });

  it("reads a file the policy allows and records the read before and after", async () => {
    const records: string[] = [];
    const { read, decisions } = await setup({
      policy: () => allowAll,
      record: (r) => {
        records.push(`authorized ${r.access} ${r.display} ${r.io} ${r.decision} ${r.turnId}`);
        return Promise.resolve((o) => {
          records.push(`outcome ${o}`);
          return Promise.resolve();
        });
      },
    });
    const r = await read({ file_path: join(dir, "notes.txt") });
    expect(r).toEqual({ text: "     1\tone\n     2\ttwo\n     3\tthree", isError: false });
    expect(records).toEqual(["authorized read notes.txt bound allow turn-1", "outcome completed"]);
    expect(decisions).toEqual(["fs:allow"]);
  });

  it("reads part of a file by offset and limit", async () => {
    const { read } = await setup({ policy: () => allowAll });
    const r = await read({ file_path: join(dir, "notes.txt"), offset: 2, limit: 1 });
    expect(r.text).toMatch(/^ {5}2\ttwo\n<system-reminder>Showing lines 2-2 of 3; read on with offset 3/);
  });

  it("refuses Orrery's own files before the policy is read", async () => {
    let read = 0;
    const s = await setup({
      policy: () => {
        read++;
        return allowAll;
      },
    });
    const r = await s.read({ file_path: join(dir, ".orrery", "config.yaml") });
    expect(r).toEqual({ text: ORRERY_READ_REFUSALS.protected, isError: true });
    expect(read).toBe(0);
    expect(s.decisions).toEqual(["fs:deny:protected"]);
  });

  it("refuses a path outside the session's directories, written or through a link", async () => {
    const s = await setup({ policy: () => allowAll });
    expect(await s.read({ file_path: join(outside, "secret.txt") })).toEqual({
      text: ORRERY_READ_REFUSALS.outside,
      isError: true,
    });
    await symlink(join(outside, "secret.txt"), join(dir, "link.txt"));
    expect(await s.read({ file_path: join(dir, "link.txt") })).toEqual({
      text: ORRERY_READ_REFUSALS.outsideLinked,
      isError: true,
    });
  });

  it("refuses a relative path, a directory and a read the policy denies", async () => {
    const s = await setup({ policy: () => denyReads });
    expect((await s.read({ file_path: "notes.txt" })).text).toBe(ORRERY_READ_REFUSALS.badInput);
    const denied = await s.read({ file_path: join(dir, "notes.txt") });
    expect(denied).toEqual({ text: expect.stringContaining("denies") as unknown, isError: true });
    expect(s.decisions).toContain("fs:deny");
    await client!.close();
    const allowed = await setup({ policy: () => allowAll });
    expect((await allowed.read({ file_path: dir })).text).toBe(ORRERY_READ_REFUSALS.notFile);
  });

  it("tells a refused caller nothing about what a path leads to (#1623 review)", async () => {
    // Inert targets whose metadata differ: a file, a link out of the roots, a directory, nothing.
    await symlink(join(outside, "secret.txt"), join(dir, "out-link"));
    await mkdir(join(dir, "sub"));
    const targets = ["notes.txt", "out-link", "sub", "nothing-here"].map((name) => join(dir, name));
    const s = await setup({ policy: () => denyReads });
    const replies = await Promise.all(targets.map((file_path) => s.read({ file_path })));
    expect(new Set(replies.map((r) => JSON.stringify(r))).size).toBe(1);
    expect(replies[0]).toEqual({ text: expect.stringContaining("denies") as unknown, isError: true });
    expect(s.decisions).toEqual(["fs:deny", "fs:deny", "fs:deny", "fs:deny"]);
    // A person who declines hears the same for each, too.
    await client!.close();
    const declined = await setup({ policy: () => askReads, answer: "reject" });
    const said: string[] = [];
    for (const file_path of targets) said.push(JSON.stringify(await declined.read({ file_path })));
    expect(new Set(said).size).toBe(1);
  });

  it("hands over no contents when the turn ends during a slow read, and records the read", async () => {
    const records: string[] = [];
    const s = await setup({
      policy: () => allowAll,
      record: () =>
        Promise.resolve((o) => {
          records.push(o);
          return Promise.resolve();
        }),
      wrapRead: async (read) => {
        const text = await read();
        await new Promise((r) => setTimeout(r, 20));
        s.state.turn = false;
        return text;
      },
    });
    expect(await s.read({ file_path: join(dir, "notes.txt") })).toEqual({
      text: ORRERY_READ_REFUSALS.withheld,
      isError: true,
    });
    expect(records).toEqual(["completed"]);
    expect(s.decisions).toEqual(["fs:allow", "fs:withheld"]);
  });

  it("hands over no contents when the policy denies the read while its outcome is recorded", async () => {
    let policy = allowAll;
    const s = await setup({
      policy: () => policy,
      record: () =>
        Promise.resolve(async (o) => {
          await new Promise((r) => setTimeout(r, 20));
          if (o === "completed") policy = denyReads;
        }),
    });
    const r = await s.read({ file_path: join(dir, "notes.txt") });
    expect(r).toEqual({ text: ORRERY_READ_REFUSALS.withheld, isError: true });
    expect(r.text).not.toContain("one");
  });

  it("asks a person about a read the policy asks about, with one-time options", async () => {
    const yes = await setup({ policy: () => askReads, answer: "allow" });
    expect((await yes.read({ file_path: join(dir, "notes.txt") })).isError).toBe(false);
    expect(yes.asked).toEqual([`Read ${join(dir, "notes.txt")}`]);
    expect(yes.decisions).toEqual(["fs:ask:allow_once"]);
    await client!.close();
    const no = await setup({ policy: () => askReads, answer: "reject" });
    const r = await no.read({ file_path: join(dir, "notes.txt") });
    expect(r).toEqual({ text: expect.stringContaining("declined") as unknown, isError: true });
  });

  it("refuses an asked read when nobody can answer", async () => {
    const s = await setup({ policy: () => askReads });
    expect((await s.read({ file_path: join(dir, "notes.txt") })).isError).toBe(true);
    expect(s.decisions).toEqual(["fs:ask:no-answerer"]);
  });

  it("does not read when the policy denies it by the time of the read", async () => {
    let policy = allowAll;
    const records: string[] = [];
    const s = await setup({
      policy: () => policy,
      record: () => {
        // The policy changes while the authorization is being recorded.
        policy = denyReads;
        return Promise.resolve((o) => {
          records.push(o);
          return Promise.resolve();
        });
      },
    });
    expect(await s.read({ file_path: join(dir, "notes.txt") })).toEqual({
      text: ORRERY_READ_REFUSALS.changed,
      isError: true,
    });
    expect(records).toEqual(["not-dispatched"]);
  });

  it("reads nothing without a recorder, before any I/O", async () => {
    let policyReads = 0;
    const s = await setup({
      policy: () => {
        policyReads++;
        return allowAll;
      },
      unrecorded: true,
    });
    expect(await s.read({ file_path: join(dir, "notes.txt") })).toEqual({
      text: ORRERY_READ_REFUSALS.unrecorded,
      isError: true,
    });
    expect(s.decisions).toContain("fs:unrecorded");
    expect(policyReads).toBeGreaterThan(0);
  });

  it("refuses the read when its authorization cannot be recorded", async () => {
    const s = await setup({ policy: () => allowAll, record: () => Promise.reject(new Error("store down")) });
    expect((await s.read({ file_path: join(dir, "notes.txt") })).text).toBe(ORRERY_READ_REFUSALS.unrecorded);
  });

  it("reads nothing outside a live turn or before the session is admitted", async () => {
    const between = await setup({ policy: () => allowAll, turn: false });
    expect((await between.read({ file_path: join(dir, "notes.txt") })).text).toBe(ORRERY_READ_REFUSALS.noTurn);
    await client!.close();
    const early = await setup({ policy: () => allowAll, admitted: false });
    expect((await early.read({ file_path: join(dir, "notes.txt") })).text).toBe(ORRERY_READ_REFUSALS.notAdmitted);
  });

  it("says a missing file does not exist only once the policy allowed reading it", async () => {
    const s = await setup({ policy: () => allowAll });
    expect((await s.read({ file_path: join(dir, "gone.txt") })).text).toBe(ORRERY_READ_REFUSALS.missing);
  });

  it("lets Claude's use of Orrery's tool through the hook and ask, in a live turn only", async () => {
    const s = await setup({ policy: () => denyReads });
    const hook = (await s.bridge.preToolUse(
      {
        hook_event_name: "PreToolUse",
        tool_name: CLAUDE_ORRERY_READ,
        tool_input: {},
        tool_use_id: "toolu_1",
        cwd: dir,
      } as never,
      "toolu_1",
      { signal: new AbortController().signal },
    )) as Record<string, unknown>;
    expect(hook).toEqual({});
    const asked = await s.bridge.canUseTool(CLAUDE_ORRERY_READ, { file_path: join(dir, "notes.txt") }, {
      signal: new AbortController().signal,
      toolUseID: "toolu_1",
    } as never);
    expect(asked).toMatchObject({ behavior: "allow" });
    expect(asked).not.toHaveProperty("updatedPermissions");
    s.state.turn = false;
    const late = (await s.bridge.preToolUse(
      {
        hook_event_name: "PreToolUse",
        tool_name: CLAUDE_ORRERY_READ,
        tool_input: {},
        tool_use_id: "toolu_2",
        cwd: dir,
      } as never,
      "toolu_2",
      { signal: new AbortController().signal },
    )) as { hookSpecificOutput?: { permissionDecision?: string } };
    expect(late.hookSpecificOutput?.permissionDecision).toBe("deny");
  });

  it("refuses a file over the size bound without reading it whole (#1623 review)", async () => {
    const big = join(dir, "big.log");
    await writeFile(big, "");
    await truncate(big, ORRERY_READ_MAX_FILE_BYTES + 1);
    const records: string[] = [];
    const s = await setup({
      policy: () => allowAll,
      record: () =>
        Promise.resolve((o) => {
          records.push(o);
          return Promise.resolve();
        }),
    });
    expect(await s.read({ file_path: big })).toEqual({ text: ORRERY_READ_REFUSALS.tooLarge, isError: true });
    expect(records).toEqual(["failed"]);
  });

  it("reads at most the bound and one byte from the descriptor, even from a file that grew", async () => {
    const file = join(dir, "grown.txt");
    await writeFile(file, "x".repeat(64 * 1024));
    const handle = await openFile(file, "r");
    const proto = Object.getPrototypeOf(handle) as {
      read: (...a: unknown[]) => Promise<{ bytesRead: number }>;
      readFile: () => Promise<unknown>;
      stat: (o?: { bigint?: boolean }) => Promise<{ size: number | bigint }>;
    };
    await handle.close();
    const readFileSpy = vi.spyOn(proto, "readFile");
    const realStat = proto.stat;
    // The descriptor claims the file is empty, as one that grew after the size was taken would.
    const statSpy = vi.spyOn(proto, "stat").mockImplementation(async function (this: unknown, o) {
      const st = await realStat.call(this, o);
      return o?.bigint
        ? st
        : Object.assign(Object.create(Object.getPrototypeOf(st) as object) as object, st, { size: 0 });
    });
    let bytes = 0;
    const realRead = proto.read;
    const readSpy = vi.spyOn(proto, "read").mockImplementation(async function (this: unknown, ...a: unknown[]) {
      const r = await realRead.apply(this, a);
      bytes += r.bytesRead;
      return r;
    });
    try {
      const binding = bindOwnedFs(file)!;
      await expect(readBound(binding, { maxBytes: 1000 })).rejects.toBeInstanceOf(OwnedFsTooLarge);
      expect(bytes).toBeGreaterThan(0);
      expect(bytes).toBeLessThanOrEqual(1001);
      expect(readFileSpy).not.toHaveBeenCalled();
      expect(await readBound(binding, { maxBytes: 64 * 1024 })).toHaveLength(64 * 1024);
    } finally {
      readFileSpy.mockRestore();
      statSpy.mockRestore();
      readSpy.mockRestore();
    }
  });

  it("numbers lines as Claude Code's Read does and cuts long ones", () => {
    expect(numbered("", 1, 10)).toContain("empty");
    expect(numbered("a\n", 5, 10)).toContain("past its end");
    expect(numbered(`${"x".repeat(2100)}\n`, 1, 10)).toBe(`     1\t${"x".repeat(2000)}…`);
  });
});

describe("where Orrery's read cannot run (#1142)", () => {
  it("is configured only on the Claude Agent SDK route", () => {
    const sdk = AgentSpecSchema.safeParse({ id: "c", driver: "claude-agent-sdk", claudeCode: { read: "orrery" } });
    expect(sdk.success).toBe(true);
    const acp = AgentSpecSchema.safeParse({ id: "c", command: "claude-agent-acp", claudeCode: { read: "orrery" } });
    expect(acp.success).toBe(false);
    expect(JSON.stringify(acp.error?.issues)).toContain("driver: claude-agent-sdk");
    expect(
      AgentSpecSchema.safeParse({ id: "c", command: "claude-agent-acp", claudeCode: { read: "native" } }).success,
    ).toBe(true);
  });

  it("refuses a remote Claude and a host without bound reads, and reserves the name orrery", () => {
    const local = new LocalHost({ id: "local", type: "local" });
    expect(claudeSdkOrreryReadRefusal("a", { host: local, recorded: true })).toBeUndefined();
    expect(claudeSdkOrreryReadRefusal("a", { remoteHostId: "box", host: local, recorded: true })).toBeInstanceOf(
      OrreryError,
    );
    expect(claudeSdkOrreryReadRefusal("a", { host: { fs: {} as never }, recorded: true })?.code).toBe("NOT_SUPPORTED");
    expect(claudeSdkOrreryReadRefusal("a", { host: local, recorded: false })?.message).toMatch(
      /no record of Orrery's file reads/,
    );
    expect(() => checkClaudeSdkMcpServers("a", [{ name: "orrery" }])).toThrow(/named "orrery"/);
  });
});

/** A whole session, with the SDK stand-in as Claude. */
describe.runIf(process.platform !== "win32")("a Claude Agent SDK session with read: orrery (#1142)", () => {
  const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));
  const open = async (orreryRead: boolean) => {
    const claude = join(dir, "claude");
    await writeFile(claude, `#!/bin/sh\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
    await chmod(claude, 0o755);
    return openClaudeSdkSession({
      agent: { id: "claude-sdk", cancelGraceMs: 2_000 },
      hostId: "local",
      cwd: dir,
      host: new LocalHost({ id: "local", type: "local" }),
      orreryRead,
      recordFsOperation: () => Promise.resolve(() => Promise.resolve()),
      preflight: {
        executable: claude,
        env: {
          PATH: process.env.PATH ?? "",
          STAND_IN_LOG: join(dir, "claude.log"),
          ...(orreryRead ? { STAND_IN_MCP_EARLY: "orrery" } : {}),
        },
      },
      startupTimeoutMs: 10_000,
      exitGraceMs: 1_000,
      logger: silentLogger,
    });
  };
  const logged = () => readFile(join(dir, "claude.log"), "utf8").catch(() => "");
  const until = async (check: () => Promise<boolean>) => {
    for (const end = Date.now() + 10_000; Date.now() < end; await new Promise((r) => setTimeout(r, 50)))
      if (await check()) return;
  };

  it("takes Claude Code's Read away, points its name at Orrery's read, and serves it", async () => {
    const session = await open(true);
    try {
      await until(async () => (await logged()).includes('"mcp"'));
      const log = await logged();
      expect(log).toContain('"name":"read_file"');
      // The SDK hands these to Claude Code as arguments or in initialize; either way they are sent.
      expect(log).toMatch(/disallowedTools[^\n]*Read/);
      expect(log).toContain(CLAUDE_ORRERY_READ);
    } finally {
      await session.close();
    }
  });

  it("leaves Read alone without it", async () => {
    const session = await open(false);
    try {
      await until(async () => (await logged()).includes('"argv"'));
      const log = await logged();
      expect(log).toContain('"argv"');
      expect(log).not.toContain(CLAUDE_ORRERY_READ);
      expect(log).not.toMatch(/disallowedTools[^\n]*Read/);
    } finally {
      await session.close();
    }
  });
});
