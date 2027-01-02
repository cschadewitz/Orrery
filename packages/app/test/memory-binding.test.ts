/**
 * Project memory's calls bound to the connection they were shown under (#1407 review): the main
 * process's half. The workspace epoch says which target a window was on, not which daemon
 * answered there or under which grant, so most of what follows moves the grant or the identity
 * and leaves the epoch alone. A note's words are private: a call made on a screen of the last
 * connection must reach no daemon at all, and what the last connection answered must reach no
 * screen.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it, vi } from "vitest";
import { DaemonClientError } from "../src/client/daemon-client.js";
import { callInConnection } from "../src/main/connection-target.js";
import { MEMORY_OUTCOME_UNKNOWN, memoryBindingHandlers, type MemoryClient } from "../src/main/memory-binding.js";
import { UI_BINDING_STALE } from "../src/main/ui-binding.js";

const A = { workspaceId: "ws-a", instanceId: "in-a" };
const B = { workspaceId: "ws-b", instanceId: "in-b" };
/** What the daemon says of a note it will not change: its words, for its own connection only. */
const REFUSED = "the note about the staging password is superseded";
const DRAFT = "The staging password rotates on Mondays.";

const READS = { digest: "memoryDigest", list: "memoryList", history: "memoryHistory" } as const;
const CHANGES = {
  accept: ["memoryAccept", { id: "mem_1", text: DRAFT }],
  reject: ["memoryReject", { id: "mem_1" }],
  undo: ["memoryUndo", { id: "mem_1" }],
  pin: ["memoryPin", { id: "mem_1", reason: DRAFT }],
  declinePin: ["memoryDeclinePin", { id: "mem_1" }],
  add: ["memoryAdd", { kind: "convention", text: DRAFT }],
  supersede: ["memorySupersede", { id: "mem_1", kind: "convention", text: DRAFT }],
  unpin: ["memoryUnpin", { id: "mem_1" }],
  forget: ["memoryForget", { id: "mem_1" }],
} as const;
type Change = keyof typeof CHANGES;
const changes = Object.keys(CHANGES) as Change[];

function fakeDaemon(name: string) {
  const seen: { method: string; params: unknown }[] = [];
  let hold: Promise<void> | undefined;
  let refuses: DaemonClientError | undefined;
  const client = Object.fromEntries(
    [...Object.values(READS), ...Object.values(CHANGES).map(([method]) => method)].map((method) => [
      method,
      async (params: unknown) => {
        seen.push({ method, params });
        await hold;
        if (refuses) throw refuses;
        return { from: name };
      },
    ]),
  ) as unknown as MemoryClient;
  return {
    client,
    seen,
    /** Every call from now on is refused, with words of this daemon's own. */
    refuse(): void {
      refuses = new DaemonClientError({ code: "MEMORY_INVALID", message: REFUSED });
    },
    hold(): () => void {
      let release!: () => void;
      hold = new Promise((resolve) => (release = resolve));
      return release;
    },
  };
}

function fixture() {
  const a = fakeDaemon("a");
  const b = fakeDaemon("b");
  const now: { epoch: number; authority: number | undefined; identity: typeof A | undefined; on: typeof a } = {
    epoch: 1,
    authority: 1,
    identity: A,
    on: a,
  };
  const selected = vi.fn(() => now.on.client);
  const handlers = memoryBindingHandlers({
    connection: () => ({
      epoch: now.epoch,
      authority: now.authority,
      ...(now.identity ? { identity: now.identity } : {}),
    }),
    client: selected,
  });
  const change = (name: Change, binding: unknown): Promise<{ binding: string }> =>
    (handlers[name] as (params: unknown) => Promise<{ binding: string }>)({ ...CHANGES[name][1], binding });
  return { a, b, now, selected, handlers, change };
}
type Fixture = ReturnType<typeof fixture>;

/** The binding of the first screen: target 1, grant 1, daemon A. */
const SHOWN = JSON.stringify([1, 1, A.workspaceId, A.instanceId]);

/** Moves the window has not heard of. All but the last leave the workspace epoch where it was. */
const MOVES: [string, (f: Fixture) => void][] = [
  ["a new grant on the same daemon", ({ now }) => void (now.authority = 2)],
  ["another daemon at the same target", ({ now, b }) => void Object.assign(now, { identity: B, on: b })],
  ["no grant at all", ({ now }) => void (now.authority = undefined)],
  ["another target", ({ now, b }) => void Object.assign(now, { epoch: 2, authority: 2, identity: B, on: b })],
];

/** Every read, asked from the first screen. */
const reads = ({ handlers }: Fixture): Promise<unknown>[] => [
  handlers.list({ expected: SHOWN }),
  handlers.digest({ expected: SHOWN }),
  handlers.history({ id: "mem_1", expected: SHOWN }),
];

async function refusal(call: Promise<unknown>): Promise<string> {
  const reason: unknown = await call.then(
    () => undefined,
    (e: unknown) => e,
  );
  expect(reason).toBeInstanceOf(DaemonClientError);
  expect((reason as DaemonClientError).error.code).toBe(UI_BINDING_STALE);
  return (reason as DaemonClientError).error.message;
}

describe("on the connection it was shown under", () => {
  it("sends each call without its binding, and answers with it", async () => {
    const { a, handlers, change } = fixture();
    expect(await handlers.list({ status: ["active"], expected: SHOWN })).toEqual({ from: "a", binding: SHOWN });
    expect(await handlers.digest({ since: "2026-12-01T00:00:00.000Z", expected: SHOWN })).toMatchObject({
      binding: SHOWN,
    });
    for (const name of changes) expect(await change(name, SHOWN)).toEqual({ from: "a", binding: SHOWN });
    expect(a.seen).toEqual([
      { method: "memoryList", params: { status: ["active"] } },
      { method: "memoryDigest", params: { since: "2026-12-01T00:00:00.000Z" } },
      ...changes.map((name) => ({ method: CHANGES[name][0], params: CHANGES[name][1] })),
    ]);
  });
});

it("passes the daemon's own refusal on while the connection stands", async () => {
  const f = fixture();
  f.a.refuse();
  const own = { error: { code: "MEMORY_INVALID", message: REFUSED } };
  for (const name of changes) await expect(f.change(name, SHOWN)).rejects.toMatchObject(own);
  await expect(f.handlers.list({ expected: SHOWN })).rejects.toMatchObject(own);
});

describe.each(MOVES)("after a move to %s", (_name, move) => {
  it("sends nothing from the last screen: no client is even selected", async () => {
    const f = fixture();
    move(f);
    for (const name of changes) expect(await refusal(f.change(name, SHOWN))).toMatch(/Nothing was changed/);
    for (const read of reads(f)) await refusal(read);
    expect(f.selected).not.toHaveBeenCalled();
    expect([...f.a.seen, ...f.b.seen]).toEqual([]);
  });

  it("hands over nothing the last connection answered, and does not say a change was not made", async () => {
    for (const name of changes) {
      const f = fixture();
      const release = f.a.hold();
      const sent = f.change(name, SHOWN);
      move(f);
      release();
      expect(await refusal(sent)).toBe(MEMORY_OUTCOME_UNKNOWN);
      expect(f.a.seen).toHaveLength(1);
      expect(f.b.seen).toEqual([]);
    }
    const f = fixture();
    const release = f.a.hold();
    const asked = reads(f);
    move(f);
    release();
    for (const read of asked) await refusal(read);
  });

  it("hands over nothing the last connection refused with, either", async () => {
    for (const name of changes) {
      const f = fixture();
      f.a.refuse();
      const release = f.a.hold();
      const sent = f.change(name, SHOWN);
      move(f);
      release();
      // Sent, so not "nothing was changed"; and none of the daemon's own words.
      expect(await refusal(sent)).toBe(MEMORY_OUTCOME_UNKNOWN);
      expect(f.a.seen).toHaveLength(1);
    }
    const f = fixture();
    f.a.refuse();
    const release = f.a.hold();
    const asked = reads(f);
    move(f);
    release();
    for (const read of asked) expect(await refusal(read)).not.toContain(REFUSED);
  });

  it("compares after the wait for readiness, when the move happened during it", async () => {
    const f = fixture();
    let ready!: () => void;
    const waiting = new Promise<void>((resolve) => (ready = resolve));
    /* The epoch the window sent still holds: it alone would let the draft through. */
    const workspace = { ready: () => waiting, assertEpoch: () => undefined };
    const sent = callInConnection(workspace, 1, () => f.change("add", SHOWN));
    const read = callInConnection(workspace, 1, () => f.handlers.list({ expected: SHOWN }));
    move(f);
    ready();
    await refusal(sent);
    await refusal(read);
    expect([...f.a.seen, ...f.b.seen]).toEqual([]);
  });
});

it("refuses a call that names no connection, or is no object", async () => {
  const f = fixture();
  for (const binding of [undefined, "", 1, null]) {
    for (const name of changes) await refusal(f.change(name, binding));
    await refusal(f.handlers.list({ expected: binding as never }));
  }
  await refusal(f.handlers.add(undefined as never));
  await refusal(f.handlers.digest(undefined as never));
  expect(f.selected).not.toHaveBeenCalled();
});

it("is how the main process answers every memory channel: no call reaches the client around it", () => {
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  for (const name of [...Object.keys(READS), ...changes])
    expect(main).toMatch(new RegExp(`handle\\("orrery:memory\\.${name}",[^;]*memoryBound\\.${name}\\(params\\)`));
  expect(main).not.toMatch(/client\(\)\.memory[A-Z]\w*\(/);
});
