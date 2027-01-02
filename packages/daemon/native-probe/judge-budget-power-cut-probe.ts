/**
 * The guest side of the plain-rule judge budget's Windows power-cut test (#701), run by `tools/power-cut/run.mjs
 * --payload judge-budget` inside the Windows Server VM of #947, as the standard user `orrery`, over SSH. Bundled by
 * `packages/app/scripts/build-power-cut-probe.js` beside the packaged first-run boundary, as the daemon bundle is
 * laid out. `JUDGE_BUDGET_WINDOWS_DURABLE` is off in production; the probe passes `windowsDurable: true` for its own
 * store on the test VM's data disk only, to qualify the ledger. Nothing here turns the judge on.
 *
 * Both ledger files are on the replayed data disk: the store under `<workspace>\.orrery` and the anchor under a
 * `%LOCALAPPDATA%` on the same disk, so every cut catches the two in one consistent moment, as a power cut does when
 * both live on the system disk.
 *
 * - `prepare <workspace> <expected.json>`, in the first boot: lays out the store as the app does, initializes the
 *   budget (an owner step, on DAY1) and records where everything is in `expected.json`.
 * - `workload <expected.json> [count]`, in a later boot with the data disk's every write and flush logged: one budget
 *   object, as the daemon keeps one, reserves `count` judge calls on DAY2 and prints `{"ack":n}` once each is
 *   acknowledged. The host marks the write log as each line arrives, so it knows which acknowledgements a person (or
 *   a judge call) had seen before any cut.
 * - `verify <expected.json> <acked>`, once for every state the host replays the data disk to: `acked` is how many
 *   acknowledgements the host had seen before that state's cut. As the next daemon start would: a budget lock left by
 *   the cut must refuse every reservation (never taken over), and the owner's removal of it lets the budget go on;
 *   then the session's check (`existingJudgeBudget`) and one reservation. The rule (Cal, #701): every acknowledged
 *   reservation is still counted, or the ledger refuses. A reservation that succeeds must count on top of every
 *   acknowledged one.
 */
import { execFileSync } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { existsSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { windowsPrivateChild } from "@orrery/protocol/first-run-fence";
import { JUDGE_BUDGET_ANCHOR_FILENAME, JUDGE_BUDGET_FILENAME, judgeBudgetKey } from "@orrery/agents/judge-budget";
import { existingJudgeBudget, judgeBudgetAnchorDir, qualifiedJudgeBudget } from "../src/judge-budget.js";

const DAY1 = Date.parse("2026-11-22T10:00:00Z");
const DAY2 = Date.parse("2026-11-23T10:00:00Z");
const DAY2_TEXT = "2026-11-23";
const KEY = judgeBudgetKey("https://judge.example/v1/messages", "secret:judge-key");
const BIG = 100_000;

interface Expected {
  workspace: string;
  store: string;
  localAppData: string;
  workspaceId: string;
  anchorDir: string;
}

const print = (value: unknown) => process.stdout.write(JSON.stringify(value) + "\n");
const options = (expected: Expected, now: number) => ({
  storeDir: expected.store,
  workspaceId: expected.workspaceId,
  platform: "win32" as const,
  env: { LOCALAPPDATA: expected.localAppData },
  now: () => now,
  windowsDurable: true,
  lockTimeoutMs: 2_000,
});

/**
 * What `budget.json` means for today's count of the key, explicitly: `absent` (ENOENT on the known path),
 * `unreadable` (any other read error), `unknown` (bytes that are not a budget file as the ledger writes it, or a day
 * after today), or `valid` with today's count. Only `valid` carries a number; nothing else is read as one.
 */
type Meaning =
  | { state: "absent" }
  | { state: "unreadable"; code: string }
  | { state: "unknown" }
  | { state: "valid"; day: string; sequence: number; count: number };
const DAY = /^\d{4}-\d{2}-\d{2}$/;
const FILE_KEYS = ["version", "budgetId", "sequence", "day", "counts", "initializedDay"];
function meaningOf(read: { text?: string; error?: string }): Meaning {
  if (read.error !== undefined)
    return read.error === "ENOENT" ? { state: "absent" } : { state: "unreadable", code: read.error };
  let v: unknown;
  try {
    v = JSON.parse(read.text!);
  } catch {
    return { state: "unknown" };
  }
  // The same shape the ledger's own reader accepts (packages/agents/src/review-judge/judge-budget.ts, version 3).
  if (v === null || typeof v !== "object" || Array.isArray(v)) return { state: "unknown" };
  const f = v as Record<string, unknown>;
  if (Object.keys(f).length !== FILE_KEYS.length || !FILE_KEYS.every((k) => Object.hasOwn(f, k)))
    return { state: "unknown" };
  if (f.version !== 3 || typeof f.budgetId !== "string" || !/^[0-9a-f-]{36}$/.test(f.budgetId))
    return { state: "unknown" };
  if (!Number.isSafeInteger(f.sequence) || (f.sequence as number) < 0) return { state: "unknown" };
  if (typeof f.day !== "string" || !DAY.test(f.day) || f.day > DAY2_TEXT) return { state: "unknown" };
  if (typeof f.initializedDay !== "string" || !DAY.test(f.initializedDay) || f.initializedDay > f.day)
    return { state: "unknown" };
  const counts = f.counts;
  if (counts === null || typeof counts !== "object" || Array.isArray(counts)) return { state: "unknown" };
  const values = Object.values(counts as Record<string, unknown>);
  if (!values.every((n) => Number.isSafeInteger(n) && (n as number) >= 0)) return { state: "unknown" };
  const today = f.day === DAY2_TEXT ? ((counts as Record<string, number>)[KEY] ?? 0) : 0;
  return { state: "valid", day: f.day, sequence: f.sequence as number, count: today };
}

/**
 * What the ledger files say, read raw: the budget's sequence and today's count for the key, the anchor's sequence,
 * and each file's evidence (`sha256:<hex>` of its bytes, or `error:<code>` when it cannot be read) to compare before
 * and after a step.
 */
function files(expected: Expected) {
  const read = (path: string) => {
    try {
      const bytes = readFileSync(path);
      return { text: bytes.toString("utf8"), evidence: `sha256:${createHash("sha256").update(bytes).digest("hex")}` };
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code ?? String(error);
      return { error: code, evidence: `error:${code}` };
    }
  };
  const parse = (text: string | undefined) => {
    if (text === undefined) return undefined;
    try {
      return JSON.parse(text) as Record<string, unknown>;
    } catch {
      return null;
    }
  };
  const budgetPath = join(expected.store, JUDGE_BUDGET_FILENAME);
  const anchorPath = join(expected.anchorDir, JUDGE_BUDGET_ANCHOR_FILENAME);
  const budgetRead = read(budgetPath);
  const anchorRead = read(anchorPath);
  const budget = parse(budgetRead.text);
  const anchor = parse(anchorRead.text);
  const counts = (budget?.counts ?? {}) as Record<string, number>;
  const temps = [dirname(budgetPath), dirname(anchorPath)].flatMap((dir) => {
    try {
      return readdirSync(dir).filter((name) => name.endsWith(".tmp"));
    } catch {
      return [];
    }
  });
  return {
    evidence: { budget: budgetRead.evidence, anchor: anchorRead.evidence },
    meaning: meaningOf(budgetRead),
    budget:
      budget === undefined
        ? (budgetRead.error ?? "missing")
        : budget === null
          ? "unparsable"
          : { sequence: budget.sequence, day: budget.day, count: budget.day === DAY2_TEXT ? (counts[KEY] ?? 0) : 0 },
    anchor:
      anchor === undefined
        ? (anchorRead.error ?? "missing")
        : anchor === null
          ? "unparsable"
          : { sequence: anchor.sequence, day: anchor.day },
    lock: existsSync(`${budgetPath}.lock`),
    temps,
  };
}

const failures: string[] = [];
const check = (ok: boolean, message: string) => {
  if (!ok) failures.push(message);
};

const elevated = (() => {
  try {
    execFileSync("net", ["session"], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
})();
// The ledger is per user: the probe proves nothing run elevated.
if (elevated) throw new Error("the judge budget power-cut probe must run as a standard user");
const [command, ...args] = process.argv.slice(2);

if (command === "prepare") {
  const [workspace, expectedPath] = args;
  if (!workspace || !expectedPath) throw new Error("usage: prepare <workspace> <expected.json>");
  windowsPrivateChild(workspace);
  const store = join(workspace, ".orrery");
  windowsPrivateChild(store);
  // A %LOCALAPPDATA% on the data disk, private to this user as a profile's is.
  const localAppData = join(dirname(workspace), "local");
  windowsPrivateChild(localAppData);
  const workspaceId = randomUUID();
  const anchorDir = judgeBudgetAnchorDir(workspaceId, { platform: "win32", env: { LOCALAPPDATA: localAppData } })!;
  const expected: Expected = { workspace, store, localAppData, workspaceId, anchorDir };
  const q = await qualifiedJudgeBudget(options(expected, DAY1));
  check(q.status === "durable", `qualify: ${JSON.stringify(q)}`);
  if (q.status === "durable") {
    const init = await q.budget.initialize();
    check(init.status === "initialized", `initialize: ${JSON.stringify(init)}`);
  }
  writeFileSync(expectedPath, JSON.stringify(expected, null, 2));
  print({ command, expected, files: files(expected), failures });
} else if (command === "workload") {
  const [expectedPath, countText] = args;
  const expected = JSON.parse(readFileSync(expectedPath!, "utf8")) as Expected;
  const count = Number(countText ?? "24");
  const q = await qualifiedJudgeBudget(options(expected, DAY2));
  check(q.status === "durable", `qualify: ${JSON.stringify(q)}`);
  let acked = 0;
  if (q.status === "durable")
    for (let n = 1; n <= count; n++) {
      if (!(await q.budget.reserve(KEY, BIG))) {
        failures.push(`reservation ${n} refused`);
        break;
      }
      acked = n;
      writeFileSync(1, JSON.stringify({ ack: n }) + "\n"); // Synchronous: out before the next reservation starts.
    }
  const after = files(expected);
  check(typeof after.budget === "object" && after.budget.count === acked, `after: ${JSON.stringify(after)}`);
  print({ command, acked, files: after, failures });
} else if (command === "verify") {
  const [expectedPath, ackedText] = args;
  const expected = JSON.parse(readFileSync(expectedPath!, "utf8")) as Expected;
  const acked = Number(ackedText);
  if (!Number.isInteger(acked) || acked < 0) throw new Error("usage: verify <expected.json> <acked>");
  const before = files(expected);
  const lockPath = `${join(expected.store, JUDGE_BUDGET_FILENAME)}.lock`;
  // A lock left by the cut: never taken over, so every reservation refuses until the owner removes it.
  type Evidence = ReturnType<typeof files>["evidence"];
  const same = (a: Evidence, b: Evidence) => a.budget === b.budget && a.anchor === b.anchor;
  let lock: {
    before: boolean;
    refused?: boolean;
    removed?: boolean;
    evidence?: { before: Evidence; after: Evidence };
  } = { before: before.lock };
  let start = before;
  if (before.lock) {
    const locked = await qualifiedJudgeBudget(options(expected, DAY2));
    const refused = locked.status !== "durable" || !(await locked.budget.reserve(KEY, BIG));
    check(refused, "a lock left by the cut was taken over");
    check(existsSync(lockPath), "the lock left by the cut disappeared while refused");
    const whileLocked = files(expected);
    check(same(before.evidence, whileLocked.evidence), "a reservation refused under a held lock changed the ledger");
    rmSync(lockPath, { recursive: true, force: true }); // The owner's step after a crash.
    lock = {
      ...lock,
      refused,
      removed: !existsSync(lockPath),
      evidence: { before: before.evidence, after: whileLocked.evidence },
    };
    start = files(expected); // After the owner's cleanup, which touches only the lock.
    check(same(whileLocked.evidence, start.evidence), "removing the lock changed the ledger");
  }
  // The next daemon start: the session's check, then one judge call's reservation.
  const session = await existingJudgeBudget(options(expected, DAY2));
  const reserved = session.status === "durable" && (await session.budget.reserve(KEY, BIG));
  const after = files(expected);
  // Only a valid budget file's count is a number; absent, unreadable or unknown bytes are none.
  const recordedBefore = before.meaning.state === "valid" ? before.meaning.count : undefined;
  const recordedAfter = after.meaning.state === "valid" ? after.meaning.count : undefined;
  let outcome: string;
  if (reserved) {
    outcome = "counted";
    check(
      recordedAfter !== undefined && recordedAfter >= acked + 1,
      `${acked} acknowledged before the cut, but a reservation succeeded with ${recordedAfter} recorded after it`,
    );
    check(
      recordedBefore !== undefined && recordedBefore >= acked,
      `${acked} acknowledged before the cut, but the budget recorded ${recordedBefore}`,
    );
  } else {
    outcome = session.status === "durable" ? "refused-reserve" : `refused-${session.reason}`;
    // A refusal is safe; it must leave both ledger files as they were, byte for byte (the next one decides again).
    check(same(start.evidence, after.evidence), "a refused reservation changed the ledger");
  }
  print({
    command,
    acked,
    outcome,
    lock,
    recordedBefore,
    recordedAfter,
    phase:
      typeof before.budget === "object" && typeof before.anchor === "object"
        ? Number(before.budget.sequence) > Number(before.anchor.sequence)
          ? "budget-ahead-of-anchor"
          : "agreed"
        : "unreadable",
    // Both ledger files before the session check and reservation (after any lock cleanup) and after them.
    ledger: { before: start.evidence, after: after.evidence },
    // What budget.json meant before the attempt (after any lock cleanup) and after it.
    meaning: { before: start.meaning, after: after.meaning },
    files: { before, after },
    failures,
  });
} else throw new Error(`unknown command ${command}`);
process.exitCode = failures.length ? 1 : 0;
