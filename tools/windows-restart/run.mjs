#!/usr/bin/env node
/**
 * The Windows 11 restart check (#1768): an interrupted first-run setup must be recognized as an
 * earlier boot's session after a real Windows 11 restart, in the installed app.
 *
 *   node tools/windows-restart/run.mjs --image <dir from build-image.mjs> --installer <Orrery x64 .exe>
 *     --probe <dir with restart-probe.mjs> --work <dir>
 *
 * On a copy of the image's PC (disk overlay, UEFI variables and TPM state):
 * 1. Boot. As the standard user `orrery`, install Orrery silently per user, as the updater does,
 *    and run the probe's `interrupt` in the installed app (Orrery.exe as Node): setup reserves its
 *    workspace and the installed daemon attests itself as its writer. The daemon keeps running.
 * 2. Restart Windows (Restart-Computer: Windows 11's Restart, a full boot). QEMU keeps running,
 *    as a PC stays powered.
 * 3. As `orrery`, run the probe's `after-restart`: the fence's boot identity must have changed
 *    and the session must be offered as a previous boot's, with the same refusals as before
 *    (the probe, packages/app/test/windows-restart/restart-probe.ts, lists R1-R4).
 *
 * Writes report.json and summary.md into <work>; exits non-zero when any check fails.
 */
import { copyFileSync, cpSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { basename, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { setTimeout as delay } from "node:timers/promises";
import { log, run, sshClient, startVm } from "./vm.mjs";

const { values } = parseArgs({
  options: {
    image: { type: "string" },
    installer: { type: "string" },
    probe: { type: "string" },
    work: { type: "string" },
  },
});
if (!values.image || !values.installer || !values.probe || !values.work)
  throw new Error("usage: run.mjs --image <dir> --installer <exe> --probe <dir> --work <dir>");
const image = resolve(values.image);
const work = resolve(values.work);
mkdirSync(work, { recursive: true });
const report = {
  image: JSON.parse(readFileSync(join(image, "image.json"), "utf8")),
  installer: {
    name: basename(values.installer),
    sha256: createHash("sha256").update(readFileSync(values.installer)).digest("hex"),
  },
  steps: [],
};
const save = () => writeFileSync(join(work, "report.json"), JSON.stringify(report, null, 2));
const step = (name, value) => {
  report.steps.push({ name, at: new Date().toISOString(), ...value });
  save();
  log(name, value);
};

// This run's PC: the image's disk under an overlay, and its own UEFI variables and TPM state.
const machine = join(work, "pc");
mkdirSync(machine, { recursive: true });
run("qemu-img", [
  "create",
  "-q",
  "-f",
  "qcow2",
  "-F",
  "qcow2",
  "-b",
  join(image, "os.qcow2"),
  join(machine, "os.qcow2"),
]);
copyFileSync(join(image, "vars.fd"), join(machine, "vars.fd"));
if (existsSync(join(image, "tpm"))) cpSync(join(image, "tpm"), join(machine, "tpm"), { recursive: true });

const ssh = sshClient({ key: join(image, "id_ed25519") });
// Where the installer put Orrery.exe, from its per-user uninstall entry (electron-builder writes
// no InstallLocation; DisplayIcon is "<install dir>\\Orrery.exe,0"), as release acceptance reads it.
const INSTALLED_APP = `$entry = @(Get-ItemProperty 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*' -ErrorAction SilentlyContinue | Where-Object DisplayName -like 'Orrery*')
     $app = if ($entry.Count -eq 1) { ($entry[0].DisplayIcon -replace ',\\d+$', '').Trim('"') } else { '' }`;
/** The probe's one JSON line, run by the installed Orrery.exe as Node, as `orrery`. */
const probe = async (args) => {
  const result = await ssh.ps(
    "orrery",
    `${INSTALLED_APP}
     if (-not $app -or -not (Test-Path $app)) { throw "Orrery is not installed: '$app'" }
     $env:ELECTRON_RUN_AS_NODE = '1'
     $out = Join-Path $env:TEMP 'restart-probe.out'; $err = Join-Path $env:TEMP 'restart-probe.err'
     # Orrery.exe is a GUI program: start it with redirected output and wait for it alone (not
     # for the daemon it may leave running, which -Wait would also wait for).
     $p = Start-Process -FilePath $app -ArgumentList @('C:\\orrery\\restart-probe.mjs', ${args.map((a) => `'${a}'`).join(", ")}) -NoNewWindow -PassThru -RedirectStandardOutput $out -RedirectStandardError $err
     $null = $p.Handle
     $p.WaitForExit()
     Get-Content -Raw $out
     $e = Get-Content -Raw $err; if ($e) { [Console]::Error.Write($e) }
     exit $p.ExitCode`,
    { timeout: 300_000 },
  );
  const line = result.stdout
    .split(/\r?\n/)
    .reverse()
    .find((l) => l.startsWith("{"));
  let value;
  try {
    value = line ? JSON.parse(line) : undefined;
  } catch {
    value = undefined;
  }
  return { status: result.status, value, stdout: result.stdout.slice(-4000), stderr: result.stderr.slice(-4000) };
};

let failed = false;
const vm = await startVm({ name: "check", work, machine });
try {
  await ssh.wait(vm, 10 * 60_000);
  step("booted", {});
  await ssh.copy("Administrator", values.installer, "C:/orrery/Orrery-Setup.exe");
  await ssh.copy("Administrator", join(resolve(values.probe), "restart-probe.mjs"), "C:/orrery/restart-probe.mjs");

  // Per user and silent, as the updater installs it.
  const install = await ssh.ps(
    "orrery",
    `$p = Start-Process -FilePath 'C:\\orrery\\Orrery-Setup.exe' -ArgumentList '/S' -Wait -PassThru
     ${INSTALLED_APP}
     [pscustomobject]@{ exit = $p.ExitCode; app = $app; installed = [bool]($app -and (Test-Path $app)); version = $entry[0].DisplayVersion } | ConvertTo-Json -Compress`,
    { timeout: 600_000 },
  );
  const installed = JSON.parse(install.stdout.trim().split(/\r?\n/).at(-1) || "{}");
  step("installed", { ...installed, stderr: install.stderr.slice(-2000) });
  if (installed.exit !== 0 || installed.installed !== true) throw new Error("the installer did not install Orrery");

  const interrupted = await probe(["interrupt", "C:\\Users\\orrery\\restart-state.json"]);
  step("interrupt", interrupted);
  if (interrupted.status !== 0 || interrupted.value?.ok !== true) throw new Error("setup could not be interrupted");
  const daemon = await ssh.ps(
    "Administrator",
    `[bool](Get-Process -Id ${Number(interrupted.value.state.daemonPid)} -ErrorAction SilentlyContinue)`,
  );
  step("daemon running at restart", { running: daemon.stdout.trim() === "True" });

  // Windows 11's Restart. The connection may drop before it answers.
  await ssh.ps("Administrator", "Restart-Computer -Force", { timeout: 60_000 });
  // Wait for SSH to go away, then to come back: the guest restarted while QEMU kept running.
  const until = Date.now() + 5 * 60_000;
  while (Date.now() < until) {
    const probeUp = await ssh.ps("Administrator", "'ready'", { timeout: 15_000 });
    if (!probeUp.stdout.includes("ready")) break;
    await delay(2000);
  }
  await ssh.wait(vm, 10 * 60_000);
  if (!vm.running()) throw new Error("the VM powered off instead of restarting");
  step("restarted", {});

  const after = await probe(["after-restart", "C:\\Users\\orrery\\restart-state.json"]);
  step("after-restart", after);
  if (after.status !== 0 || after.value?.ok !== true) failed = true;
} catch (error) {
  failed = true;
  step("error", { error: error instanceof Error ? (error.stack ?? error.message) : String(error) });
  await vm.shoot("error");
} finally {
  await ssh.powerOff().catch(() => undefined);
  await vm.waitExit(5 * 60_000).catch(() => undefined);
  await vm.kill();
}

const after = report.steps.find((s) => s.name === "after-restart")?.value;
const interrupt = report.steps.find((s) => s.name === "interrupt")?.value;
const lines = [
  `## Windows 11 restart check: ${failed ? "FAILED" : "passed"}`,
  "",
  `- PC: ${report.image.caption} ${report.image.display ?? ""} (build ${report.image.build}), Secure Boot ${report.image.secureBoot}, TPM ${report.image.tpm}, Fast Startup ${report.image.fastStartup}`,
  `- Installer: \`${report.installer.name}\` sha256 \`${report.installer.sha256}\``,
  "",
  "| Identity | Before restart | After restart |",
  "| --- | --- | --- |",
  ...[
    ["Fence boot id (`fenceBoot().bootId`)", (i) => i?.fence?.bootId],
    ["Boot counter (`BootId`)", (i) => i?.start?.bootCount],
    ["Boot environment GUID", (i) => i?.bootEnvironment],
    ["Last boot (Windows)", (i) => i?.lastBoot],
  ].map(([label, get]) => `| ${label} | ${get(interrupt?.state?.before) ?? "?"} | ${get(after?.now) ?? "?"} |`),
  "",
  "| Check | Result |",
  "| --- | --- |",
  ...Object.entries({ ...(interrupt?.sameBoot ?? {}), ...(after?.checks ?? {}) }).map(
    ([name, ok]) => `| ${name} | ${ok ? "pass" : "**FAIL**"} |`,
  ),
];
writeFileSync(join(work, "summary.md"), lines.join("\n") + "\n");
report.passed = !failed;
save();
log(failed ? "FAILED" : "passed");
process.exit(failed ? 1 : 0);
