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
import { randomUUID } from "node:crypto";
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

/** What the ledger files say, read raw: the budget's sequence and today's count for the key, the anchor's sequence. */
function files(expected: Expected) {
  const read = (path: string) => {
    try {
      return { text: readFileSync(path, "utf8") };
    } catch (error) {
      return { error: (error as NodeJS.ErrnoException).code ?? String(error) };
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
  let lock: { before: boolean; refused?: boolean; removed?: boolean } = { before: before.lock };
  if (before.lock) {
    const locked = await qualifiedJudgeBudget(options(expected, DAY2));
    const refused = locked.status !== "durable" || !(await locked.budget.reserve(KEY, BIG));
    check(refused, "a lock left by the cut was taken over");
    check(existsSync(lockPath), "the lock left by the cut disappeared while refused");
    rmSync(lockPath, { recursive: true, force: true }); // The owner's step after a crash.
    lock = { ...lock, refused, removed: !existsSync(lockPath) };
  }
  // The next daemon start: the session's check, then one judge call's reservation.
  const session = await existingJudgeBudget(options(expected, DAY2));
  const reserved = session.status === "durable" && (await session.budget.reserve(KEY, BIG));
  const after = files(expected);
  const recordedBefore = typeof before.budget === "object" ? Number(before.budget.count) : undefined;
  const recordedAfter = typeof after.budget === "object" ? Number(after.budget.count) : undefined;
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
    // A refusal is safe; it must leave the files as they were (the next reservation decides again).
    check(JSON.stringify(after.budget) === JSON.stringify(before.budget), "a refused reservation changed the budget");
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
    files: { before, after },
    failures,
  });
} else throw new Error(`unknown command ${command}`);
process.exitCode = failures.length ? 1 : 0;
