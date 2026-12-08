/**
 * Native NTFS acceptance for the plain-rule judge's Windows budget ledger (#701), run by
 * `.github/workflows/windows-judge-budget.yml` (bundled by `packages/app/scripts/build-judge-budget-probe.js`) on a
 * Windows runner AS A STANDARD USER, beside the packaged first-run boundary, as the daemon bundle is laid out.
 *
 * `JUDGE_BUDGET_WINDOWS_DURABLE` is off in production; the probe passes `windowsDurable: true` for its own disposable
 * stores only, to qualify the ledger. Nothing here turns the judge on. It checks:
 *
 * 1. Off by default: without the probe's override, Windows answers `platform` and creates nothing.
 * 2. Layout and ACLs: the anchor under this user's `%LOCALAPPDATA%\Orrery\judge-budget-anchors\<workspace>` and the
 *    store's `review-judge`, every directory created by the boundary with a protected DACL, and every directory and
 *    ledger file owned by this user with Allow ACEs for this user or SYSTEM only.
 * 3. Reopen: a fresh budget over the same files (a restart) keeps the count; the limit holds across reopenings.
 * 4. Refused writes: an anchor ledger directory or a budget file that grants Everyone is refused, and the ledger is
 *    left as it was.
 * 5. Crash and restart: a child process reserves in a loop and prints each acknowledged reservation; the probe kills
 *    it (`taskkill /F`) at a varying point, `CYCLES` times. After each kill the budget must refuse while the dead
 *    child's lock is there (no takeover), and once the owner removes the lock, the recorded count for the key must be
 *    at least every reservation the child saw acknowledged (none disappears, no budget is given back) and at most one
 *    more (the one in flight). A process kill is not a power cut: the receipt says so.
 *
 * Prints one JSON receipt; exits non-zero on failure.
 */
import { execFileSync, spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, lstatSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { windowsPrivateChild } from "@orrery/protocol/first-run-fence";
import { JUDGE_BUDGET_ANCHOR_FILENAME, JUDGE_BUDGET_FILENAME, judgeBudgetKey } from "@orrery/agents/judge-budget";
import { judgeBudgetAnchorDir, qualifiedJudgeBudget } from "../src/judge-budget.js";

const DAY1 = Date.parse("2026-11-22T10:00:00Z");
const DAY2 = Date.parse("2026-11-23T10:00:00Z");
const DAY3 = Date.parse("2026-11-24T10:00:00Z");
const KEY = judgeBudgetKey("https://judge.example/v1/messages", "secret:judge-key");
const BIG = 100_000;
const CYCLES = 20;

/** This user's own profile from the registry: the process inherits the launcher's USERPROFILE and LOCALAPPDATA. */
function profileOf(sid: string): string {
  const text = execFileSync(
    "reg",
    ["query", `HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList\\${sid}`, "/v", "ProfileImagePath"],
    { encoding: "utf8" },
  );
  const match = /ProfileImagePath\s+REG_(?:EXPAND_)?SZ\s+(.+)/.exec(text);
  if (!match) throw new Error(`no profile for ${sid}`);
  return match[1]!.trim().replace(/%SystemDrive%/i, process.env.SystemDrive ?? "C:");
}
const me = execFileSync("whoami", ["/user", "/fo", "csv", "/nh"], { encoding: "utf8" })
  .trim()
  .split(",")[1]!
  .replace(/"/g, "");
const profile = profileOf(me);
const env = { LOCALAPPDATA: join(profile, "AppData", "Local") };

const options = (storeDir: string, workspaceId: string, now: number) => ({
  storeDir,
  workspaceId,
  platform: "win32" as const,
  env,
  home: profile,
  now: () => now,
  windowsDurable: true,
  lockTimeoutMs: 1_000,
});

// The child: reserve in a loop at DAY2 and print every acknowledgement, until killed.
if (process.argv[2] === "--child") {
  const [, , , storeDir, workspaceId] = process.argv;
  const q = await qualifiedJudgeBudget(options(storeDir!, workspaceId!, DAY2));
  if (q.status !== "durable") throw new Error(`child: ${JSON.stringify(q)}`);
  for (let n = 1; ; n++) {
    if (!(await q.budget.reserve(KEY, BIG))) {
      writeFileSync(1, `refused ${n}\n`);
      process.exit(3);
    }
    writeFileSync(1, `ack ${n}\n`); // Synchronous: printed before the next reservation starts.
  }
}

const failures: string[] = [];
const check = (ok: boolean, message: string) => {
  if (!ok) failures.push(message);
};
const SYSTEM = "S-1-5-18";
const elevated = (() => {
  try {
    execFileSync("net", ["session"], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
})();

interface Descriptor {
  path: string;
  owner: string;
  protected: boolean;
  rules: { sid: string; inherited: boolean; type: string }[];
}
function descriptors(paths: string[]): Descriptor[] {
  const list = join(profile, "orrery-judge-probe-paths.txt");
  writeFileSync(list, paths.join("\r\n"));
  const script = `
$ErrorActionPreference = 'Stop'
$sid = [System.Security.Principal.SecurityIdentifier]
$out = foreach ($p in (Get-Content -LiteralPath $env:PROBE_PATHS)) {
  $acl = Get-Acl -LiteralPath $p
  [pscustomobject]@{
    path = [string]$p
    owner = $acl.GetOwner($sid).Value
    protected = $acl.AreAccessRulesProtected
    rules = @($acl.GetAccessRules($true, $true, $sid) | ForEach-Object {
      [pscustomobject]@{ sid = $_.IdentityReference.Value; inherited = $_.IsInherited; type = "$($_.AccessControlType)" } })
  }
}
ConvertTo-Json -InputObject @($out) -Depth 5 -Compress`;
  const text = execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", script], {
    encoding: "utf8",
    env: {
      ...Object.fromEntries(Object.entries(process.env).filter(([key]) => key.toLowerCase() !== "psmodulepath")),
      PROBE_PATHS: list,
    },
    maxBuffer: 16 * 1024 * 1024,
  });
  return JSON.parse(text) as Descriptor[];
}
const grantEveryone = (path: string) => execFileSync("icacls", [path, "/grant", "*S-1-1-0:(R)"], { stdio: "ignore" });

/** A store as the app lays it out: boundary-created private directories. */
function appStore(name: string): string {
  const workspace = join(profile, name);
  rmSync(workspace, { recursive: true, force: true });
  windowsPrivateChild(workspace);
  const store = join(workspace, ".orrery");
  windowsPrivateChild(store);
  return store;
}
const recorded = (storeDir: string): { sequence: number; count: number } => {
  const file = JSON.parse(readFileSync(join(storeDir, JUDGE_BUDGET_FILENAME), "utf8")) as {
    sequence: number;
    counts: Record<string, number>;
  };
  return { sequence: file.sequence, count: file.counts[KEY] ?? 0 };
};

// 1. Off by default.
{
  const store = appStore("orrery-judge-probe-off");
  const workspaceId = randomUUID();
  const { windowsDurable: _ignored, ...production } = options(store, workspaceId, DAY1);
  const off = await qualifiedJudgeBudget(production);
  check(off.status === "unavailable" && off.reason === "platform", `default: ${JSON.stringify(off)}`);
  check(!existsSync(judgeBudgetAnchorDir(workspaceId, { platform: "win32", env })!), "default: anchor created");
}

// 2 and 3. Layout, ACLs, reopen.
const workspaceId = randomUUID();
const store = appStore("orrery-judge-probe");
const anchorDir = judgeBudgetAnchorDir(workspaceId, { platform: "win32", env })!;
{
  const q = await qualifiedJudgeBudget(options(store, workspaceId, DAY1));
  check(q.status === "durable", `qualify: ${JSON.stringify(q)}`);
  if (q.status === "durable") {
    const init = await q.budget.initialize();
    check(init.status === "initialized", `initialize: ${JSON.stringify(init)}`);
    check(!(await q.budget.reserve(KEY, 3)), "the day initialized must count as spent");
  }
  const ledgerFiles = [join(store, JUDGE_BUDGET_FILENAME), join(anchorDir, JUDGE_BUDGET_ANCHOR_FILENAME)];
  const created = [
    join(env.LOCALAPPDATA, "Orrery", "judge-budget-anchors"),
    anchorDir,
    dirname(ledgerFiles[1]!),
    dirname(ledgerFiles[0]!),
  ];
  for (const entry of descriptors([...created, ...ledgerFiles])) {
    check(entry.owner === me, `${entry.path}: owner ${entry.owner}`);
    for (const rule of entry.rules) {
      check([me, SYSTEM].includes(rule.sid), `${entry.path}: ACE for ${rule.sid}`);
      check(rule.type === "Allow", `${entry.path}: ${rule.type} ACE`);
    }
    if (lstatSync(entry.path).isDirectory()) check(entry.protected, `${entry.path}: DACL not protected`);
  }
  for (const file of ledgerFiles) check(statSync(file).nlink === 1, `${file}: hard-linked`);
  // A restart is a fresh budget over the same files.
  for (let i = 1; i <= 3; i++) {
    const again = await qualifiedJudgeBudget(options(store, workspaceId, DAY2));
    check(again.status === "durable" && (await again.budget.reserve(KEY, 3)), `reopen ${i}: refused`);
  }
  const fourth = await qualifiedJudgeBudget(options(store, workspaceId, DAY2));
  check(fourth.status === "durable" && !(await fourth.budget.reserve(KEY, 3)), "reopen: the limit did not hold");
  check(recorded(store).count === 3, `reopen: recorded ${recorded(store).count}, expected 3`);
}

// 4. Refused writes leave the ledger as it was.
{
  const before = readFileSync(join(store, JUDGE_BUDGET_FILENAME), "utf8");
  grantEveryone(join(anchorDir, "review-judge"));
  const shared = await qualifiedJudgeBudget(options(store, workspaceId, DAY3));
  check(
    shared.status !== "durable" || !(await shared.budget.reserve(KEY, BIG)),
    "anchor ledger open to Everyone: reserved",
  );
  check(readFileSync(join(store, JUDGE_BUDGET_FILENAME), "utf8") === before, "anchor ledger open: budget changed");

  const second = appStore("orrery-judge-probe-shared-file");
  const secondId = randomUUID();
  const q = await qualifiedJudgeBudget(options(second, secondId, DAY1));
  if (q.status === "durable") await q.budget.initialize();
  grantEveryone(join(second, JUDGE_BUDGET_FILENAME));
  const sharedBefore = readFileSync(join(second, JUDGE_BUDGET_FILENAME), "utf8");
  const reopened = await qualifiedJudgeBudget(options(second, secondId, DAY2));
  check(
    reopened.status !== "durable" || !(await reopened.budget.reserve(KEY, BIG)),
    "budget file open to Everyone: reserved",
  );
  check(
    readFileSync(join(second, JUDGE_BUDGET_FILENAME), "utf8") === sharedBefore,
    "budget file open to Everyone: replaced",
  );
}

// 5. Crash and restart.
const crash = appStore("orrery-judge-probe-crash");
const crashId = randomUUID();
const cycles: { acked: number; recorded: number; lockLeft: boolean; refusedWhileLocked: boolean }[] = [];
{
  const q = await qualifiedJudgeBudget(options(crash, crashId, DAY1));
  if (q.status === "durable") await q.budget.initialize();
  let acknowledged = 0;
  for (let cycle = 0; cycle < CYCLES; cycle++) {
    const child = spawn(process.execPath, [process.argv[1]!, "--child", crash, crashId], {
      stdio: ["ignore", "pipe", "inherit"],
      windowsHide: true,
    });
    let seen = 0;
    let buffer = "";
    const target = 3 + ((cycle * 7) % 23); // Kill at a different point each cycle.
    await new Promise<void>((resolve) => {
      child.stdout.on("data", (chunk: Buffer) => {
        buffer += chunk.toString("utf8");
        const lines = buffer.split("\n");
        buffer = lines.pop()!;
        for (const line of lines) if (line.startsWith("ack ")) seen = Number(line.slice(4));
        if (seen >= target && child.exitCode === null) {
          try {
            execFileSync("taskkill", ["/F", "/PID", String(child.pid)], { stdio: "ignore" });
          } catch {
            // Already gone.
          }
        }
      });
      child.on("exit", () => resolve());
    });
    acknowledged += seen;
    const lock = `${join(crash, JUDGE_BUDGET_FILENAME)}.lock`;
    const lockLeft = existsSync(lock);
    let refusedWhileLocked = true;
    if (lockLeft) {
      const locked = await qualifiedJudgeBudget(options(crash, crashId, DAY2));
      refusedWhileLocked = locked.status !== "durable" || !(await locked.budget.reserve(KEY, BIG));
      check(refusedWhileLocked, `cycle ${cycle}: a dead child's lock was taken over`);
      rmSync(lock, { recursive: true, force: true }); // The owner's step after a crash.
    }
    const now = recorded(crash).count;
    check(now >= acknowledged, `cycle ${cycle}: ${acknowledged} acknowledged but ${now} recorded`);
    check(now <= acknowledged + 1, `cycle ${cycle}: ${now} recorded, more than ${acknowledged} + 1 in flight`);
    // A reservation recorded but never seen acknowledged (killed between commit and print) still counts.
    acknowledged = now;
    cycles.push({ acked: seen, recorded: now, lockLeft, refusedWhileLocked });
  }
  const after = await qualifiedJudgeBudget(options(crash, crashId, DAY2));
  check(after.status === "durable" && (await after.budget.reserve(KEY, BIG)), "after the crashes: refused");
  check(recorded(crash).count === acknowledged + 1, "after the crashes: count did not continue");
}

if (elevated) failures.push("probe ran elevated; it must run as a standard user");
process.stdout.write(
  JSON.stringify(
    {
      schema: "orrery-judge-budget-windows-receipt/1",
      user: me,
      elevated,
      crash: { kind: "process-kill (taskkill /F), not a power cut", cycles },
      failures,
    },
    null,
    2,
  ) + "\n",
);
process.exitCode = failures.length ? 1 : 0;
