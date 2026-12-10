#!/usr/bin/env node
/**
 * The Windows power-cut test (#947). Proves that Windows store format carryover survives a power
 * cut on NTFS, in every order Windows may leave its writes on disk.
 *
 *   node tools/power-cut/run.mjs --image <dir from build-image.mjs> --probe <power-cut probe bundle>
 *     --work <dir> [--cuts 64] [--seed N] [--max-flush-points 400] [--logger auto|dm|qemu]
 *
 * 1. Prepare (boot 1): a fresh NTFS data disk; the probe builds an older-format store on it and
 *    asks for carryover, which must be refused in that boot, leaving two backup slots stamped with
 *    the boot's real BootId. The VM powers off.
 * 2. Workload (boot 2, a cold start, so a real new BootId): every write and flush the guest
 *    sends to the data disk is logged, by Linux dm-log-writes (or QEMU's blklogwrites driver
 *    where the runner's kernel lacks it). The probe carries the store forward into slot 1 and
 *    makes the new format's first writes. The VM powers off.
 * 3. Verify (boot 3): the data disk is replayed to every flush point and to random cuts between
 *    flushes (write-log.mjs). For each state, the disk is taken offline in the running guest,
 *    overwritten with that state, and brought online: Windows mounts it and replays its NTFS
 *    journal exactly as after a power cut. The probe then checks #947's invariants and starts the
 *    carryover again, as the next Orrery start would.
 *
 * Writes report.json and summary.md into <work>; exits non-zero on any failed state, or when the
 * states replayed missed a phase of the carryover (the harness then proved too little).
 *
 * `--payload judge-budget` runs the plain-rule judge's Windows budget ledger (#701) through the same three boots
 * instead (packages/daemon/native-probe/judge-budget-power-cut-probe.ts): prepare initializes a budget on the data
 * disk, the workload reserves judge calls and prints each acknowledgement, which the host marks in the write log as
 * it arrives (so it needs dm-log-writes), and verify gets, per state, how many acknowledgements came before its cut.
 * Every one must still be counted, or the ledger must refuse (tools/power-cut/judge-receipt.mjs).
 */
import {
  closeSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  openSync,
  readFileSync,
  readSync,
  statSync,
  writeFileSync,
  writeSync,
} from "node:fs";
import { join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { applyEntries, chooseStates, readLog } from "./write-log.mjs";
import { ackedBefore, judgeReceipt, scopedJudgeReceipt } from "./judge-receipt.mjs";
import { lockReceipt } from "./receipt.mjs";
import { log, run, sshClient, startVm } from "./vm.mjs";

const { values } = parseArgs({
  options: {
    image: { type: "string" },
    probe: { type: "string" },
    work: { type: "string" },
    cuts: { type: "string", default: "64" },
    seed: { type: "string" },
    "max-flush-points": { type: "string", default: "400" },
    logger: { type: "string", default: "auto" },
    // What the guest runs: the store carryover (#947) or the judge budget ledger (#701).
    payload: { type: "string", default: "carryover" },
    // judge-budget only: how many reservations the workload acknowledges.
    reservations: { type: "string", default: "24" },
    // Stop replaying after this many minutes, so the report still uploads inside the job limit.
    // A run that stops early fails: it proved less than it chose to.
    "budget-minutes": { type: "string", default: "100" },
  },
});
if (!values.image || !values.probe || !values.work)
  throw new Error("usage: run.mjs --image <dir> --probe <dir> --work <dir>");
const PAYLOADS = { carryover: "power-cut.mjs", "judge-budget": "judge-budget-power-cut.mjs" };
const payload = values.payload;
if (!Object.hasOwn(PAYLOADS, payload)) throw new Error(`--payload must be one of ${Object.keys(PAYLOADS).join(", ")}`);
const judge = payload === "judge-budget";
const work = resolve(values.work);
mkdirSync(work, { recursive: true });
const key = join(values.image, "id_ed25519");
const seed = Number(values.seed ?? Math.floor(Math.random() * 2 ** 31));
const DATA_BYTES = 1 << 30;
const LOG_BYTES = 16 * 2 ** 30;
const report = {
  payload,
  // Which run, attempt and tested head wrote this report, for a later job that reads it (judge-scoped.mjs).
  run: {
    id: process.env.GITHUB_RUN_ID ?? null,
    attempt: process.env.GITHUB_RUN_ATTEMPT ?? null,
    head: process.env.POWER_CUT_HEAD_SHA ?? null,
    // The commit actually checked out and run (for a pull request, GitHub's merge commit), as evidence beside the label.
    checkout: run("git", ["rev-parse", "HEAD"], { allowFailure: true }).stdout?.trim() || null,
  },
  seed,
  startedAt: new Date().toISOString(),
  image: JSON.parse(readFileSync(join(values.image, "image.json"), "utf8")),
};
const save = () => writeFileSync(join(work, "report.json"), JSON.stringify(report, null, 2));

// The system disk: a throwaway overlay over the cached image, kept across the three boots.
const os = join(work, "os.qcow2");
run("qemu-img", ["create", "-q", "-f", "qcow2", "-F", "qcow2", "-b", resolve(values.image, "os.qcow2"), os]);
const rawDisk = (path) => ({
  driver: "raw",
  "node-name": "data",
  file: { driver: "file", filename: path, aio: "native", cache: { direct: true } },
});
const ssh = sshClient({ key });
const GUEST_EXPECTED = `"$env:USERPROFILE\\power-cut-expected.json"`;
const probe = (args) =>
  `& C:\\orrery\\probe\\bin\\node.exe C:\\orrery\\probe\\bin\\${PAYLOADS[payload]} ${args}; exit $LASTEXITCODE`;
const lastJson = (text) =>
  JSON.parse(
    text
      .trim()
      .split(/\r?\n/)
      .filter((l) => l.startsWith("{"))
      .at(-1) ?? "null",
  );
/** The System event log's newest record id, to read only the events after it. */
const LAST_RECORD = "(Get-WinEvent -LogName System -MaxEvents 1).RecordId";
const DATA_DISK =
  "Get-Disk | Where-Object { $_.BusType -eq 'SATA' -and $_.Size -eq 1GB -and -not $_.IsBoot -and -not $_.IsSystem }";

async function boot(name, data, body) {
  const vm = await startVm({ name, work, os, data: { blockdev: data } });
  try {
    await ssh.wait(vm, 15 * 60_000);
    await body(vm);
    await ssh.powerOff();
    await vm.waitExit(10 * 60_000);
  } finally {
    await vm.kill();
  }
}

// 1. Prepare.
const data = join(work, "data.img");
writeFileSync(data, "");
run("truncate", ["-s", String(DATA_BYTES), data]);
await boot("prepare", rawDisk(data), async () => {
  await ssh.copy("Administrator", values.probe, "C:/orrery/probe");
  await ssh.must(
    "Administrator",
    `$ErrorActionPreference = 'Stop'
     $disk = ${DATA_DISK}
     if (@($disk).Count -ne 1) { throw "expected one SATA data disk, found $(@($disk).Count)" }
     Set-Disk -Number $disk.Number -IsOffline $false
     Set-Disk -Number $disk.Number -IsReadOnly $false
     Initialize-Disk -Number $disk.Number -PartitionStyle GPT
     New-Partition -DiskNumber $disk.Number -UseMaximumSize -DriveLetter D | Format-Volume -FileSystem NTFS -NewFileSystemLabel ORRERYDATA -Confirm:$false | Out-Null
     # A home for the store on the data disk, private to orrery like a profile folder (the
     # first-run boundary refuses ancestors that other accounts may change; a data drive's root
     # is the one exception it allows, as Windows creates it).
     # Format-Volume leaves the root owned by NETWORK SERVICE (the storage service formats it),
     # an owner the first-run boundary does not trust; the test hands it to Administrators.
     icacls.exe D:\\ /setowner '*S-1-5-32-544' | Out-Null
     New-Item -ItemType Directory -Path D:\\home | Out-Null
     icacls.exe D:\\home /inheritance:r /grant:r 'orrery:(OI)(CI)F' 'SYSTEM:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' | Out-Null
     Add-MpPreference -ExclusionPath 'D:\\'
     (Get-Volume -DriveLetter D).FileSystem`,
  );
  const prepared = await ssh.ps("orrery", probe(`prepare D:\\home\\ws ${GUEST_EXPECTED}`));
  report.prepare = lastJson(prepared.stdout);
  log("prepare", prepared.stdout.trim(), prepared.stderr.trim());
  if (prepared.status !== 0) throw new Error(`prepare failed:\n${prepared.stdout}\n${prepared.stderr}`);
  await ssh.fetch("orrery", "power-cut-expected.json", join(work, "expected.json"));
});
save();

// 2. Workload, with every write logged.
const base = join(work, "base.img");
copyFileSync(data, base);
const writeLog = join(work, "write.log");
writeFileSync(writeLog, "");
run("truncate", ["-s", String(LOG_BYTES), writeLog]);
const dmAvailable = () => run("sudo", ["modprobe", "dm-log-writes"], { allowFailure: true }).status === 0;
const logger = values.logger === "auto" ? (dmAvailable() ? "dm" : "qemu") : values.logger;
// The judge payload places each acknowledgement in the write log with a mark, which only dm-log-writes takes.
if (judge && logger !== "dm")
  throw new Error("the judge-budget payload needs dm-log-writes (marks per acknowledgement)");
report.logger = logger;
log(`logging writes with ${logger === "dm" ? "Linux dm-log-writes" : "QEMU blklogwrites"}`);
let loops = [];
let blockdev;
const mark = (name) => {
  if (logger === "dm") run("sudo", ["dmsetup", "message", "orrery-cut", "0", "mark", name]);
};
if (logger === "dm") {
  loops = [data, writeLog].map((file) => run("sudo", ["losetup", "--find", "--show", file]).stdout.trim());
  const sectors = run("sudo", ["blockdev", "--getsz", loops[0]]).stdout.trim();
  run("sudo", ["dmsetup", "create", "orrery-cut", "--table", `0 ${sectors} log-writes ${loops[0]} ${loops[1]}`]);
  run("sudo", [
    "chown",
    process.env.USER ?? "runner",
    "/dev/mapper/orrery-cut",
    run("readlink", ["-f", "/dev/mapper/orrery-cut"]).stdout.trim(),
  ]);
  blockdev = {
    driver: "raw",
    "node-name": "data",
    file: { driver: "host_device", filename: "/dev/mapper/orrery-cut", aio: "native", cache: { direct: true } },
  };
} else {
  blockdev = {
    driver: "blklogwrites",
    "node-name": "data",
    file: { driver: "raw", file: { driver: "file", filename: data, aio: "native", cache: { direct: true } } },
    log: { driver: "file", filename: writeLog, cache: { direct: true } },
    "log-sector-size": 512,
  };
}
try {
  await boot("workload", blockdev, async () => {
    mark("workload-start");
    const done = judge
      ? await ssh.ps("orrery", probe(`workload ${GUEST_EXPECTED} ${Number(values.reservations)}`), {
          // Mark each acknowledgement as the host sees it: every write before the mark was made before it was seen.
          onLine: (line) => {
            const ack = /^\{"ack":(\d+)\}$/.exec(line.trim());
            if (ack) mark(`ack-${ack[1]}`);
          },
        })
      : await ssh.ps("orrery", probe(`workload ${GUEST_EXPECTED}`));
    mark("workload-end");
    report.workload = lastJson(done.stdout);
    log("workload", done.stdout.trim(), done.stderr.trim());
    if (done.status !== 0) throw new Error(`workload failed:\n${done.stdout}\n${done.stderr}`);
  });
} finally {
  if (logger === "dm") {
    run("sudo", ["dmsetup", "remove", "orrery-cut"], { allowFailure: true });
    for (const loop of loops) run("sudo", ["losetup", "-d", loop], { allowFailure: true });
  }
}
save();

// 3. Replay and verify.
const { entries, counted, sectorSize } = readLog(writeLog);
const marks = entries.filter((e) => e.mark).map((e) => ({ index: e.index, mark: e.mark }));
const states = chooseStates(entries, {
  cuts: Number(values.cuts),
  seed,
  maxFlushPoints: Number(values["max-flush-points"]),
  focus: logger === "dm" ? ["workload-start", "workload-end"] : undefined,
});
report.log = {
  entries: entries.length,
  counted,
  sectorSize,
  flushes: entries.filter((e) => e.flags & 1n).length,
  fua: entries.filter((e) => e.flags & 2n).length,
  bytes: entries.reduce((n, e) => n + (e.data !== undefined ? e.sectors : 0), 0),
  marks,
  states: states.length,
};
log("write log", report.log);
save();

const verifyDisk = join(work, "verify.img");
copyFileSync(base, verifyDisk);
const current = join(work, "current.img");
copyFileSync(base, current);
const logFd = openSync(writeLog, "r");
const currentFd = openSync(current, "r+");
let applied = 0;
const results = [];
/** Overwrite the verify disk in place with `current`, then apply `extra`. */
function materialize(state) {
  applyEntries(logFd, currentFd, entries.slice(applied, state.base));
  applied = state.base;
  const fd = openSync(verifyDisk, "r+");
  try {
    const chunk = Buffer.alloc(8 << 20);
    for (let at = 0; at < DATA_BYTES; at += chunk.length) {
      const got = readSync(currentFd, chunk, 0, chunk.length, at);
      writeSync(fd, chunk, 0, got, at);
    }
    applyEntries(
      logFd,
      fd,
      state.extra.map((i) => entries[i]),
      state.torn,
    );
  } finally {
    closeSync(fd);
  }
}
await boot("verify", rawDisk(verifyDisk), async (vm) => {
  // Windows keeps the letter D for this disk (same GPT disk and partition) across offline/online.
  const offline = () => ssh.must("Administrator", `$d = ${DATA_DISK}; Set-Disk -Number $d.Number -IsOffline $true`);
  /**
   * NTFS's own System-log events after `from` (a record id), oldest first: corruption found, self-healing. Read
   * before any volume scan, which can repair the volume and add its own.
   */
  const ntfsEvents = async (from) => {
    if (!Number.isInteger(from)) return { error: "no record id before the attempt" };
    const got = await ssh.ps(
      "Administrator",
      `$q = "*[System[(Provider[@Name='Ntfs'] or Provider[@Name='Microsoft-Windows-Ntfs']) and EventRecordID > ${from}]]"
       $e = @(Get-WinEvent -LogName System -FilterXPath $q -ErrorAction SilentlyContinue | Sort-Object RecordId |
         ForEach-Object { [pscustomobject]@{ recordId = $_.RecordId; id = $_.Id; level = $_.LevelDisplayName; message = ($_.Message -replace '\\s+', ' ') } })
       ConvertTo-Json -InputObject $e -Compress -Depth 3`,
      { timeout: 120_000 },
    );
    try {
      return JSON.parse(got.stdout.trim() || "[]");
    } catch {
      return { error: `${got.stdout}${got.stderr}`.trim() };
    }
  };
  const online = () =>
    ssh.ps(
      "Administrator",
      `"rid-mount $(${LAST_RECORD})"
       $d = ${DATA_DISK}; Set-Disk -Number $d.Number -IsOffline $false
       for ($i = 0; $i -lt 120; $i++) { if (Test-Path 'D:\\home') { "rid-verify $(${LAST_RECORD})"; 'mounted'; exit 0 }; Start-Sleep -Milliseconds 500 }
       Get-Volume | Format-Table -AutoSize | Out-String; exit 3`,
      { timeout: 120_000 },
    );
  const deadline = Date.now() + Number(values["budget-minutes"]) * 60_000;
  // The last flush point (the whole log) is always verified, even when the budget runs out first: states go in order of `base`, so
  // the replay skips ahead to it rather than stopping (the run still counts as incomplete).
  const end = states.findLastIndex((st) => st.extra.length === 0); // The last flush point: the whole log.
  for (const [i, state] of states.entries()) {
    if (!vm.running()) throw new Error("the verify VM stopped");
    if (Date.now() > deadline && !report.incomplete) {
      report.incomplete = `replay budget spent after ${i} of ${states.length} states`;
      log(report.incomplete);
    }
    if (report.incomplete && i !== end) continue;
    await offline();
    materialize(state);
    const started = Date.now();
    const mounted = await online();
    let result;
    // judge-budget: the acknowledgements the host saw before this state's cut, which the receipt holds the guest to.
    const expectedAcked = judge ? ackedBefore(marks, state.base) : undefined;
    if (mounted.status !== 0)
      result = { failures: [`the data volume did not mount: ${mounted.stdout} ${mounted.stderr}`] };
    else {
      const args = judge ? `verify ${GUEST_EXPECTED} ${expectedAcked}` : `verify ${GUEST_EXPECTED}`;
      const checked = await ssh.ps("orrery", probe(args), { timeout: 180_000 });
      result = lastJson(checked.stdout) ?? {
        failures: [`no result (exit ${checked.status}): ${checked.stdout} ${checked.stderr}`],
      };
      if (checked.status !== 0 && !result.failures?.length)
        result.failures = [`exit ${checked.status}: ${checked.stderr}`];
      result.exit = checked.status;
    }
    results.push({
      state: state.name,
      base: state.base,
      extra: state.extra.length,
      torn: Object.keys(state.torn ?? {}).length,
      ms: Date.now() - started,
      ...result,
      // After the guest's fields, so the guest cannot set it.
      ...(judge ? { expectedAcked } : {}),
    });
    // judge-budget: a ledger file the guest could not read (neither bytes nor absence) gives no proof; scan the volume
    // to tell a file system the replay model broke from a ledger the product left wrong.
    const unreadable =
      judge &&
      [result.ledger?.before, result.ledger?.after]
        .flatMap((e) => [e?.budget, e?.anchor])
        .some((v) => typeof v === "string" && v.startsWith("error:") && v !== "error:ENOENT");
    if (result.failures?.length || unreadable) {
      // What NTFS reported while the state was mounted and while the probe ran, read before the scan (which can
      // repair the volume and log its own events). Kept apart from the probe's outcome, which stays as it was.
      const rid = (name) => Number(new RegExp(`^${name} (\\d+)\\s*$`, "m").exec(mounted.stdout)?.[1]);
      const atMount = rid("rid-mount");
      const atVerify = rid("rid-verify");
      const events = await ntfsEvents(atMount);
      result.ntfs = Array.isArray(events)
        ? {
            // The System log's last record id before mounting the state and before the probe ran.
            window: { mount: atMount, verify: atVerify },
            mount: events.filter((e) => !(e.recordId > atVerify)),
            attempt: events.filter((e) => e.recordId > atVerify),
          }
        : events;
      results.at(-1).ntfs = result.ntfs;
      // Is the volume itself consistent? An online scan tells a file system the replay model broke from a store the
      // product left wrong; it can also repair, so it runs last.
      const scan = await ssh.ps(
        "Administrator",
        `Repair-Volume -DriveLetter D -Scan | Out-String; fsutil dirty query D:`,
        { timeout: 300_000 },
      );
      result.volumeScan = `${scan.stdout}${scan.stderr}`.trim();
      results.at(-1).volumeScan = result.volumeScan;
      log(
        `${result.failures?.length ? "FAIL" : "UNREADABLE"} ${state.name}`,
        result.failures ?? [],
        result.diagnostics ?? [],
        result.volumeScan,
      );
      await vm.shoot(`fail-${i}`);
    }
    report.results = results;
    save();
    if (i % 10 === 0 || i === states.length - 1)
      log(
        `${i + 1}/${states.length} ${state.name}: ${result.phase ?? "?"} ${result.outcome ?? "?"} ${(result.slots ?? []).join(",")} lock=${result.lock?.before ?? "?"}`,
      );
  }
  // The empty-directory case on purpose, on the last state (rare in a replay): must be refused.
  if (vm.running() && !judge) {
    const checked = await ssh.ps("orrery", probe(`empty-lock ${GUEST_EXPECTED}`), { timeout: 180_000 });
    report.emptyLock = {
      ...(lastJson(checked.stdout) ?? {
        failures: [`no result (exit ${checked.status}): ${checked.stdout} ${checked.stderr}`],
      }),
      exit: checked.status,
    };
    log("empty lock", report.emptyLock);
    save();
  }
});
closeSync(logFd);
closeSync(currentFd);

if (judge) {
  finishJudge();
  process.exit(process.exitCode ?? 0);
}

// Coverage: the states must reach into every phase of the carryover, or the run proves too little.
const count = (predicate) => results.filter(predicate).length;
const coverage = {
  "old store, slots blank": count((r) => r.phase === "unmarked" && r.slots?.every((s) => s === "blank")),
  "archive partly written": count((r) => r.phase === "unmarked" && r.slots?.[0] === "other"),
  "archive complete, marker not yet on disk": count(
    (r) => r.phase === "unmarked" && r.slots?.[0]?.startsWith("archive"),
  ),
  "marker on disk, before the new format's writes": count((r) => r.phase === "marked" && !r.newWrites),
  "marker on disk, new format's writes on disk": count((r) => r.phase === "marked" && r.newWrites),
};
// The lock receipt (#947 review): states whose cut left the format lock held by the interrupted
// start, and what the next start did with it. At least one such lock must have been recovered.
const receipt = lockReceipt(results, report.emptyLock);
const outcomes = {};
for (const r of results) outcomes[r.outcome ?? "none"] = (outcomes[r.outcome ?? "none"] ?? 0) + 1;
const failed = results.filter((r) => r.failures?.length);
const warned = results.filter((r) => r.warnings?.length);
const missing = Object.entries(coverage)
  .filter(([name, n]) => n === 0 && name !== "old store, slots blank")
  .map(([name]) => name);
if (!receipt.recovered.length) missing.push("a format lock left by the interrupted start, recovered");
const emptyLockFailed = !receipt.emptyOnPurpose.proved;
const emptyReplayFailed = receipt.emptyInReplay.some((r) => !r.refused);
Object.assign(report, {
  finishedAt: new Date().toISOString(),
  coverage,
  outcomes,
  failed: failed.length,
  warned: warned.length,
  missing,
  lockReceipt: receipt,
  results,
});
save();

const lines = [
  "## Windows power-cut test (#947)",
  "",
  `Image: ${report.image.product} ${report.image.installation} ${report.image.build}. Writes logged by ${logger === "dm" ? "Linux dm-log-writes" : "QEMU blklogwrites"}: ${report.log.entries} entries, ${report.log.flushes} flushes, ${report.log.fua} FUA, ${(report.log.bytes / 2 ** 20).toFixed(1)} MiB. Seed ${seed}.`,
  "",
  `**${results.length} disk states verified, ${failed.length} failed.** ${warned.length} with warnings.`,
  "",
  "| Phase reached by the cut | States |",
  "| --- | --- |",
  ...Object.entries(coverage).map(([name, n]) => `| ${name} | ${n} |`),
  "",
  "| Next start's outcome | States |",
  "| --- | --- |",
  ...Object.entries(outcomes).map(([name, n]) => `| ${name} | ${n} |`),
  "",
  ...(missing.length ? [`**Not reached:** ${missing.join("; ")}.`, ""] : []),
  "**Format lock left by the cut** (empty directories are refused, never reclaimed):",
  "",
  `- Held by the interrupted start and recovered by the next start: ${receipt.recovered.length} states (${["token", "torn"].map((k) => `${receipt.recovered.filter((r) => r.kind === k).length} ${k}`).join(", ")}).`,
  `- Empty directory reached by a cut: ${receipt.emptyInReplay.length} states, ${receipt.emptyInReplay.filter((r) => r.refused).length} refused safely.`,
  `- Empty directory made on purpose: ${receipt.emptyOnPurpose.proved ? `refused (${receipt.emptyOnPurpose.outcome}) and left as it was` : `NOT PROVED (exit ${receipt.emptyOnPurpose.exit}, outcome ${receipt.emptyOnPurpose.outcome}): ${(receipt.emptyOnPurpose.failures ?? []).join("; ")}`}.`,
  "",
  ...(report.incomplete ? [`**Incomplete:** ${report.incomplete}.`, ""] : []),
  ...failed.slice(0, 20).map((r) => `- FAIL \`${r.state}\`: ${r.failures.join("; ")}`),
  ...warned.slice(0, 10).map((r) => `- warning \`${r.state}\`: ${r.warnings.join("; ")}`),
];
writeFileSync(join(work, "summary.md"), lines.join("\n") + "\n");
if (process.env.GITHUB_STEP_SUMMARY)
  writeFileSync(process.env.GITHUB_STEP_SUMMARY, lines.join("\n") + "\n", { flag: "a" });
process.stdout.write(lines.join("\n") + "\n");
if (failed.length || missing.length || report.incomplete || emptyLockFailed || emptyReplayFailed) process.exitCode = 1;
if (!existsSync(join(work, "report.json")) || statSync(join(work, "report.json")).size === 0) process.exitCode = 1;
// Nothing else should keep the process alive; make sure of it.
process.exit(process.exitCode ?? 0);

/** The judge payload's report: its receipt instead of the carryover's coverage. */
function finishJudge() {
  const receipt = judgeReceipt(results, report.workload);
  const scoped = scopedJudgeReceipt(results, report.workload);
  const strictPassed =
    !results.filter((r) => r.failures?.length).length &&
    !receipt.missing.length &&
    !receipt.unproved.length &&
    !report.incomplete;
  const scopedPassed = !scoped.missing.length && !scoped.unproved.length && !report.incomplete;
  const failed = results.filter((r) => r.failures?.length);
  const damaged = results.filter(
    (r) =>
      (Array.isArray(r.ntfs?.mount) && r.ntfs.mount.length) ||
      (Array.isArray(r.ntfs?.attempt) && r.ntfs.attempt.length) ||
      /dirty|Errors/i.test(r.volumeScan?.replace(/is NOT Dirty|NoErrorsFound/g, "") ?? ""),
  );
  const outcomes = {};
  for (const r of results) outcomes[r.outcome ?? "none"] = (outcomes[r.outcome ?? "none"] ?? 0) + 1;
  Object.assign(report, {
    finishedAt: new Date().toISOString(),
    outcomes,
    failed: failed.length,
    damaged: damaged.map((r) => r.state),
    receipt,
    strictPassed,
    scoped: { ...scoped, passed: scopedPassed },
    results,
  });
  save();
  const lines = [
    "## Windows power-cut test: judge budget ledger (#701)",
    "",
    `Image: ${report.image.product} ${report.image.installation} ${report.image.build}. Writes logged by Linux dm-log-writes: ${report.log.entries} entries, ${report.log.flushes} flushes, ${report.log.fua} FUA. Seed ${seed}.`,
    "",
    `The workload acknowledged **${receipt.workloadAcked ?? "?"}** reservations. **${results.length} disk states verified, ${failed.length} failed.**`,
    "",
    `**Strict receipt: ${strictPassed ? "PASSED" : "FAILED"}.** Every acknowledged reservation still counted, or the ledger refused with both files byte for byte unchanged, in every replayed state.`,
    "",
    `**Scoped receipt: ${scopedPassed ? "PASSED" : "FAILED"}.** In the replayed states, no tested next-start reservation succeeded below the acknowledged count: each state passes the strict rule, or NTFS itself reported damage on the volume in that state and the next start refused with budget.json absent or at or above the acknowledged count (${scoped.corruptRefused.length} states). Reported only: this job's result is the strict receipt's.`,
    "",
    "### Strict receipt",
    "",
    "| Next start | States |",
    "| --- | --- |",
    ...Object.entries(outcomes).map(([name, n]) => `| ${name} | ${n} |`),
    "",
    `- Counted a new reservation on top of every acknowledged one: ${receipt.counted} states (${receipt.countedAfterAcks} after at least one acknowledgement; the last state saw ${receipt.maxAcked}).`,
    `- Cut between the budget's commit and its anchor's, then counted: ${receipt.inFlight} states.`,
    `- Budget lock left by the cut, refused until removed, then counted: ${receipt.lockRecovered.length} states.`,
    `- Refused (safe): ${receipt.refused.length} states${receipt.refused.length ? ` (${receipt.refused.map((r) => `${r.state} ${r.outcome} after ${r.acked}`).join("; ")})` : ""}.`,
    "",
    ...(receipt.missing.length ? [`**Not reached:** ${receipt.missing.join("; ")}.`, ""] : []),
    ...(receipt.unproved.length
      ? [
          `**No proof from:** ${receipt.unproved.slice(0, 20).join(", ")}.`,
          "",
          ...results
            .filter((r) => r.volumeScan && receipt.unproved.includes(r.state))
            .slice(0, 10)
            .map(
              (r) =>
                `- \`${r.state}\` ledger ${JSON.stringify(r.ledger)}; volume scan: ${r.volumeScan.replace(/\s+/g, " ")}`,
            ),
          "",
        ]
      : []),
    ...(report.incomplete ? [`**Incomplete:** ${report.incomplete}.`, ""] : []),
    ...failed.slice(0, 20).map((r) => `- FAIL \`${r.state}\`: ${r.failures.join("; ")}`),
    // Reported beside the outcomes, never instead of them: a state stays failed or unproved whatever NTFS said.
    ...(damaged.length
      ? [
          "",
          `**File system damage reported** (NTFS events or a dirty volume; these states keep their outcome above):`,
          "",
          ...damaged.slice(0, 20).map((r) => {
            const events = (where) =>
              Array.isArray(r.ntfs?.[where])
                ? r.ntfs[where].map((e) => `${e.id}: ${e.message}`).join(" / ") || "none"
                : "?";
            return `- \`${r.state}\` (${r.failures?.length ? "failed" : "no proof"}): NTFS while mounting: ${events("mount")}; during the attempt: ${events("attempt")}; scan: ${(r.volumeScan ?? "").replace(/\s+/g, " ")}`;
          }),
        ]
      : []),
    "",
    "### Scoped receipt",
    "",
    `- Diagnosed by NTFS and refused at or above the floor: ${scoped.corruptRefused.length} states${scoped.corruptRefused.length ? ` (${scoped.corruptRefused.map((r) => `${r.state} ${r.outcome} after ${r.acked}, budget.json ${r.before} -> ${r.after}, NTFS events ${r.events.join(",")}`).join("; ")})` : ""}.`,
    ...(scoped.unproved.length ? [`- **No proof from:** ${scoped.unproved.slice(0, 20).join(", ")}.`] : []),
    ...(scoped.missing.length ? [`- **Not reached:** ${scoped.missing.join("; ")}.`] : []),
  ];
  writeFileSync(join(work, "summary.md"), lines.join("\n") + "\n");
  if (process.env.GITHUB_STEP_SUMMARY)
    writeFileSync(process.env.GITHUB_STEP_SUMMARY, lines.join("\n") + "\n", { flag: "a" });
  process.stdout.write(lines.join("\n") + "\n");
  // The job's result is the strict receipt's; the scoped one is reported beside it, never as this job's status.
  if (!strictPassed) process.exitCode = 1;
}
