#!/usr/bin/env node
/**
 * Build the Windows 11 restart check's PC (#1768) unattended: Windows 11 Enterprise Evaluation
 * installed from Microsoft's evaluation ISO onto a UEFI PC with Secure Boot and a TPM 2.0 under
 * QEMU/KVM (vm.mjs), configured by image/orrery-setup.ps1, then booted once more to check that
 * SSH works as Administrator and as the standard user `orrery`, and that Windows reports Secure
 * Boot on and a TPM present.
 *
 *   node tools/windows-restart/build-image.mjs --iso <windows.iso> --out <dir>
 *
 * <dir> then holds the PC (os.qcow2, the UEFI variables vars.fd and the TPM state tpm/), the
 * test SSH key (id_ed25519, only ever used against this VM on 127.0.0.1) and image.json.
 * Screenshots of every boot are kept in <dir>/work/screens.
 */
import { randomBytes } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { setTimeout as delay } from "node:timers/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { log, OVMF_VARS, run, sshClient, startVm } from "./vm.mjs";

const here = fileURLToPath(new URL(".", import.meta.url));
const { values } = parseArgs({ options: { iso: { type: "string" }, out: { type: "string" } } });
if (!values.iso || !values.out) throw new Error("usage: build-image.mjs --iso <windows.iso> --out <dir>");
const out = values.out;
const work = join(out, "work");
// Empty <dir>, which may be a mount point the runner user owns but cannot remove.
mkdirSync(out, { recursive: true });
for (const name of readdirSync(out)) rmSync(join(out, name), { recursive: true, force: true });
mkdirSync(work, { recursive: true });

// The answer file and setup script go on a second CD; Setup finds autounattend.xml at its root.
const key = join(out, "id_ed25519");
run("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-C", "orrery-restart-check", "-f", key]);
const cd = join(work, "cidata");
mkdirSync(cd);
// Letters and digits only (no XML escaping needed), with every class Windows' policy asks for.
const password = `Or1-${randomBytes(18)
  .toString("base64url")
  .replace(/[^A-Za-z0-9]/g, "x")}`;
writeFileSync(
  join(cd, "autounattend.xml"),
  readFileSync(join(here, "image", "autounattend.xml"), "utf8").replaceAll("__ADMIN_PASSWORD__", password),
);
copyFileSync(join(here, "image", "orrery-setup.ps1"), join(cd, "orrery-setup.ps1"));
copyFileSync(`${key}.pub`, join(cd, "orrery-test-key.pub"));
const cidata = join(work, "cidata.iso");
run("xorriso", ["-as", "mkisofs", "-quiet", "-J", "-r", "-V", "ORRERYCFG", "-o", cidata, cd]);

// Windows 11 asks for at least 64 GB; the qcow2 grows only as Windows writes.
run("qemu-img", ["create", "-q", "-f", "qcow2", join(out, "os.qcow2"), "80G"]);
copyFileSync(OVMF_VARS, join(out, "vars.fd"));

const started = Date.now();
const install = await startVm({
  name: "install",
  work,
  machine: out,
  cdroms: [values.iso, cidata],
  pressKey: true,
  screenEvery: 60_000,
});
// Setup, its restarts, OOBE and orrery-setup.ps1 end with the guest powering off. Windows 11
// may turn that power-off into a restart, to finish adding OpenSSH Server (a Feature on Demand):
// once setup has reported, a guest still running after a few minutes is powered off over SSH.
const serialPath = join(work, "install.serial.log");
const reported = () => existsSync(serialPath) && /ORRERY-SETUP-(OK|FAILED)/.test(readFileSync(serialPath, "utf8"));
const installUntil = Date.now() + 90 * 60_000;
while (install.running() && !reported() && Date.now() < installUntil) await delay(10_000);
if (install.running() && reported()) {
  const off = await Promise.race([install.exited, delay(8 * 60_000, undefined, { ref: false })]);
  if (!off) {
    log("setup reported but the guest is still running; powering it off over SSH");
    const ssh = sshClient({ key });
    try {
      await ssh.wait(install, 20 * 60_000);
      await ssh.powerOff();
    } catch (error) {
      // It may still power itself off meanwhile, which is what this waits for.
      if (install.running()) throw error;
    }
  }
}
await install.waitExit(Math.max(10 * 60_000, installUntil - Date.now()));
const installMinutes = (Date.now() - started) / 60000;
log(`install finished in ${installMinutes.toFixed(1)} min`);
const serial = readFileSync(join(work, "install.serial.log"), "utf8");
if (!serial.includes("ORRERY-SETUP-OK"))
  throw new Error(`orrery-setup.ps1 did not report success on the serial port:\n${serial.slice(-4000)}`);
log("setup reported", serial.trim());

// Boot once more: SSH must work for both users, and setup must have finished.
const smoke = await startVm({ name: "smoke", work, machine: out });
const ssh = sshClient({ key });
let info;
try {
  await ssh.wait(smoke, 8 * 60_000);
  const setupLog = (await ssh.ps("Administrator", "Get-Content -Raw C:\\orrery-setup.log")).stdout;
  writeFileSync(join(work, "orrery-setup.log"), setupLog);
  const done = (await ssh.ps("Administrator", "Test-Path C:\\orrery-setup.done")).stdout.trim();
  if (done !== "True") throw new Error(`orrery-setup.ps1 did not finish:\n${setupLog}`);
  info = JSON.parse(
    await ssh.must(
      "Administrator",
      `$v = Get-ItemProperty 'HKLM:\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion'
       [pscustomobject]@{ product = $v.ProductName; edition = $v.EditionID; installation = $v.InstallationType; build = "$($v.CurrentBuild).$($v.UBR)"; display = $v.DisplayVersion;
         caption = (Get-CimInstance Win32_OperatingSystem).Caption; secureBoot = [bool](Confirm-SecureBootUEFI); tpm = [bool](Get-Tpm).TpmPresent;
         fastStartup = (Get-ItemProperty 'HKLM:\\SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Power').HiberbootEnabled;
         sleepStates = ((powercfg.exe /a) -join ' ');
         license = ((cscript.exe //NoLogo "$env:SystemRoot\\System32\\slmgr.vbs" /xpr) -join ' ').Trim() } | ConvertTo-Json -Compress`,
    ),
  );
  // A Windows 11 PC as Windows 11 requires one: anything else is not the machine this checks.
  if (!/\bWindows 11\b/.test(info.caption ?? "") || info.secureBoot !== true || info.tpm !== true)
    throw new Error(`not a Windows 11 PC with Secure Boot and a TPM: ${JSON.stringify(info)}`);
  const asUser = await ssh.ps("orrery", "whoami");
  if (asUser.status !== 0) {
    const why = await ssh.ps(
      "Administrator",
      `Get-WinEvent -LogName OpenSSH/Operational -MaxEvents 15 | Format-List TimeCreated, Message | Out-String -Width 200
       icacls.exe C:\\Users\\orrery\\.ssh C:\\Users\\orrery\\.ssh\\authorized_keys`,
    );
    throw new Error(`SSH as orrery failed: ${asUser.stderr}\n${why.stdout}${why.stderr}`);
  }
  const user = asUser.stdout.trim();
  if (!/\\orrery$/i.test(user)) throw new Error(`SSH as orrery ran as ${user}`);
  // Leave the image powered off cleanly.
  await ssh.powerOff();
  await smoke.waitExit(10 * 60_000);
} finally {
  await smoke.kill();
}
const image = { ...info, installMinutes: Number(installMinutes.toFixed(1)), builtAt: new Date().toISOString() };
writeFileSync(join(out, "image.json"), JSON.stringify(image, null, 2));
log("image ready", image);
process.exit(0);
