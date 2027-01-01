/** The files of a run, read page by page (#2544): when the daemon is asked, for what, and what is held. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FileEntry, FilesListParams, FilesListResult } from "@orrery/protocol";
import type { BridgeResult } from "../../src/bridge.js";
import { FileLister, FOLLOW_EVERY_MS } from "../src/files/list/file-lister.js";

const entry = (path: string): FileEntry => ({
  ref: { kind: "workspace", runId: "r", path },
  name: path,
  mediaType: "text/plain",
  source: "written",
});
type Answer = BridgeResult<FilesListResult>;
const REFUSED = (code: string): Answer => ({ ok: false, error: { code, message: "no" } });

let there: string[];
let pageSize: number;
let asked: FilesListParams[];
/** The answers that are held back, with what each will be. */
let open: (() => void)[];
let held: boolean;
let refuse: ((params: FilesListParams) => Answer | undefined) | undefined;
let took: number;
let lister: FileLister;

const settle = () => vi.advanceTimersByTimeAsync(0);
const names = () => lister.read().files?.map((file) => file.entry.name);
const cursors = () => asked.map(({ cursor }) => cursor);

beforeEach(() => {
  vi.useFakeTimers();
  there = Array.from({ length: 10 }, (_, n) => `f${n}`);
  [pageSize, asked, open, held, refuse, took] = [4, [], [], false, undefined, 0];
  lister = new FileLister(
    async (params) => {
      asked.push(params);
      const from = Number(params.cursor ?? 0);
      const answer: Answer = refuse?.(params) ?? {
        ok: true,
        result: {
          entries: there.slice(from, from + pageSize).map(entry),
          ...(from + pageSize < there.length ? { nextCursor: String(from + pageSize) } : { incomplete: "Not all." }),
        },
      };
      if (took > 0) await new Promise((resolve) => setTimeout(resolve, took));
      if (held) await new Promise<void>((resolve) => open.push(resolve));
      return answer;
    },
    { runId: "r", stepRunId: "s" },
  );
});
afterEach(() => vi.useRealTimers());

describe("a list of files", () => {
  it("asks for nothing until it is on screen, and then for the first page only", async () => {
    lister.changed();
    await settle();
    expect(asked).toEqual([]);
    lister.setActive(true);
    await settle();
    expect(asked[0]).toEqual({ runId: "r", stepRunId: "s", limit: 100 });
    expect(names()).toEqual(["f0", "f1", "f2", "f3"]);
  });

  it("reads on when it is told to, one listing at a time, to the last page", async () => {
    held = true;
    lister.setActive(true);
    lister.readMore();
    lister.readMore();
    lister.changed();
    await settle();
    expect(asked).toHaveLength(1);
    held = false;
    open.shift()!();
    await settle();
    expect(cursors()).toEqual([undefined, "4"]);
    lister.readMore();
    await settle();
    expect(names()).toEqual(there);
    expect(lister.read()).toMatchObject({ more: false, incomplete: "Not all.", withheld: false });
    lister.readMore();
    await settle();
    expect(asked).toHaveLength(3);
  });

  it("goes past pages that are empty", async () => {
    refuse = ({ cursor }) =>
      cursor === undefined ? { ok: true, result: { entries: [], nextCursor: "4", withheld: true } } : undefined;
    lister.setActive(true);
    await settle();
    expect(names()).toEqual(["f4", "f5", "f6", "f7"]);
  });

  it("follows the run: what is held is read again together, and no more than that", async () => {
    lister.setActive(true);
    lister.readMore();
    await settle();
    expect(names()).toHaveLength(8);
    const [first] = lister.read().files!;
    const seen: (number | undefined)[] = [];
    lister.subscribe(() => seen.push(lister.read().files?.length));
    there = ["new", ...there.filter((name) => name !== "f2")];
    asked = [];
    lister.changed();
    lister.changed();
    await vi.advanceTimersByTimeAsync(FOLLOW_EVERY_MS);
    expect(cursors()).toEqual([undefined, "4"]);
    expect(names()).toEqual(["new", "f0", "f1", "f3", "f4", "f5", "f6", "f7"]);
    // The list was whole all the time, and a file that stayed is the same one.
    expect(new Set(seen)).toEqual(new Set([8]));
    expect(lister.read().files![1]!.id).toBe(first!.id);
    await vi.advanceTimersByTimeAsync(10 * FOLLOW_EVERY_MS);
    expect(asked).toHaveLength(2);
  });

  it("looks again after a pause, and after a longer one when the last look took long", async () => {
    lister.setActive(true);
    await settle();
    lister.changed();
    await vi.advanceTimersByTimeAsync(FOLLOW_EVERY_MS - 1);
    expect(asked).toHaveLength(1);
    took = 2_000;
    await vi.advanceTimersByTimeAsync(1);
    expect(asked).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(2_000);
    lister.changed();
    await vi.advanceTimersByTimeAsync(19_999);
    expect(asked).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(1);
    expect(asked).toHaveLength(3);
  });

  it("stops when it is out of sight, also between two pages, and goes on when it is back", async () => {
    lister.setActive(true);
    lister.readMore();
    await settle();
    asked = [];
    held = true;
    lister.changed();
    await vi.advanceTimersByTimeAsync(FOLLOW_EVERY_MS);
    lister.setActive(false);
    held = false;
    there = ["new", ...there];
    open.shift()!();
    await vi.advanceTimersByTimeAsync(100 * FOLLOW_EVERY_MS);
    expect(asked).toHaveLength(1);
    expect(names()).toHaveLength(8);
    lister.changed();
    lister.readMore();
    await vi.advanceTimersByTimeAsync(100 * FOLLOW_EVERY_MS);
    expect(asked).toHaveLength(1);
    lister.setActive(true);
    await vi.advanceTimersByTimeAsync(FOLLOW_EVERY_MS);
    expect(names()).toContain("new");
  });

  it("starts again when the daemon does not know the place any more", async () => {
    lister.setActive(true);
    await settle();
    refuse = ({ cursor }) => (cursor === "4" && asked.length === 2 ? REFUSED("PROTOCOL_MESSAGE") : undefined);
    lister.readMore();
    await settle();
    expect(cursors()).toEqual([undefined, "4", undefined]);
    expect(lister.read()).toMatchObject({ failed: false, more: true });
    lister.readMore();
    await settle();
    expect(names()).toHaveLength(8);
  });

  it("asks no more after a failure until it is told to, and keeps what it has", async () => {
    lister.setActive(true);
    await settle();
    refuse = () => REFUSED("DAEMON_UNREACHABLE");
    lister.readMore();
    await settle();
    expect(lister.read()).toMatchObject({ failed: true, reading: false });
    lister.changed();
    lister.readMore();
    await vi.advanceTimersByTimeAsync(100 * FOLLOW_EVERY_MS);
    expect(asked).toHaveLength(2);
    expect(names()).toHaveLength(4);
    refuse = undefined;
    lister.retry();
    await settle();
    expect(lister.read().failed).toBe(false);
    expect(names()).toHaveLength(8);
  });

  it("tries again by itself once it can be asked again", async () => {
    refuse = () => REFUSED("DAEMON_UNREACHABLE");
    lister.setActive(true);
    await settle();
    expect(lister.read()).toMatchObject({ failed: true });
    refuse = undefined;
    lister.setActive(false);
    lister.setActive(true);
    await settle();
    expect(names()).toHaveLength(4);
  });
});
