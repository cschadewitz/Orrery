/**
 * The Windows 11 VM of the restart check (#1768): a PC as Windows 11 requires one, under
 * QEMU/KVM on a GitHub-hosted Ubuntu runner. UEFI with Secure Boot on (OVMF with Microsoft's keys
 * enrolled), a TPM 2.0 (swtpm), SMM, the system disk on SATA and an e1000e NIC on QEMU's user
 * network with SSH forwarded to 127.0.0.1. The SSH and command helpers are the power-cut test's
 * (tools/power-cut/vm.mjs); only the machine differs.
 */
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, rmSync } from "node:fs";
import { createConnection } from "node:net";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { log } from "../power-cut/vm.mjs";

export { log, run, runAsync, sshClient } from "../power-cut/vm.mjs";

/** Ubuntu 24.04's OVMF: the Secure Boot build, and variables with Microsoft's keys enrolled. */
export const OVMF_CODE = "/usr/share/OVMF/OVMF_CODE_4M.secboot.fd";
export const OVMF_VARS = "/usr/share/OVMF/OVMF_VARS_4M.ms.fd";

async function qmpConnect(path) {
  for (let i = 0; i < 100 && !existsSync(path); i++) await delay(100);
  const socket = createConnection(path);
  await new Promise((resolve, reject) => socket.once("connect", resolve).once("error", reject));
  let buffer = "";
  const waiting = [];
  socket.on("data", (chunk) => {
    buffer += chunk.toString("utf8");
    for (let at = buffer.indexOf("\n"); at >= 0; at = buffer.indexOf("\n")) {
      const line = buffer.slice(0, at).trim();
      buffer = buffer.slice(at + 1);
      if (!line) continue;
      const message = JSON.parse(line);
      if ("return" in message || "error" in message || "QMP" in message) waiting.shift()?.(message);
    }
  });
  socket.on("error", () => undefined);
  const next = () => new Promise((resolve) => waiting.push(resolve));
  await next();
  const execute = async (command, args) => {
    const reply = next();
    socket.write(JSON.stringify(args ? { execute: command, arguments: args } : { execute: command }) + "\n");
    const message = await reply;
    if (message.error) throw new Error(`QMP ${command}: ${message.error.desc}`);
    return message.return;
  };
  await execute("qmp_capabilities");
  return { execute, close: () => socket.destroy() };
}

/**
 * Start the VM. `machine` is a directory holding the system disk `os.qcow2`, the UEFI variable
 * store `vars.fd` and the TPM's state `tpm/`, all of which the guest changes, as a PC's would.
 * `cdroms` are ISO paths; `pressKey` taps the space bar for the first 40 s, which answers the
 * Windows ISO's "Press any key to boot from CD or DVD" (the install's first boot only).
 */
export async function startVm({
  name,
  work,
  machine,
  cdroms = [],
  pressKey = false,
  sshPort = 2222,
  screenEvery = 30_000,
}) {
  const qmpPath = join(work, `${name}.qmp`);
  const tpmSocket = join(work, `${name}.tpm.sock`);
  rmSync(qmpPath, { force: true });
  rmSync(tpmSocket, { force: true });
  const screens = join(work, "screens", name);
  mkdirSync(screens, { recursive: true });
  mkdirSync(join(machine, "tpm"), { recursive: true });
  const tpm = spawn(
    "swtpm",
    [
      "socket",
      "--tpm2",
      "--tpmstate",
      `dir=${join(machine, "tpm")}`,
      "--ctrl",
      `type=unixio,path=${tpmSocket}`,
      "--terminate",
    ],
    { stdio: ["ignore", "inherit", "inherit"] },
  );
  for (let i = 0; i < 100 && !existsSync(tpmSocket); i++) await delay(100);
  if (!existsSync(tpmSocket)) {
    tpm.kill("SIGKILL");
    throw new Error("swtpm did not start");
  }
  const args = [
    "-name",
    name,
    "-machine",
    "q35,smm=on,accel=kvm",
    "-global",
    "driver=cfi.pflash01,property=secure,value=on",
    "-drive",
    `if=pflash,format=raw,unit=0,readonly=on,file=${OVMF_CODE}`,
    "-drive",
    `if=pflash,format=raw,unit=1,file=${join(machine, "vars.fd")}`,
    "-chardev",
    `socket,id=chrtpm,path=${tpmSocket}`,
    "-tpmdev",
    "emulator,id=tpm0,chardev=chrtpm",
    "-device",
    "tpm-tis,tpmdev=tpm0",
    "-cpu",
    "host",
    "-smp",
    "2",
    "-m",
    "4096",
    "-rtc",
    "base=utc",
    "-display",
    "none",
    "-vga",
    "std",
    "-qmp",
    `unix:${qmpPath},server=on,wait=off`,
    "-serial",
    `file:${join(work, `${name}.serial.log`)}`,
    "-drive",
    `if=none,id=os,file=${join(machine, "os.qcow2")},format=qcow2,cache=writeback,discard=unmap`,
    "-device",
    "ide-hd,drive=os,bus=ide.0,bootindex=1",
    "-netdev",
    `user,id=n0,hostfwd=tcp:127.0.0.1:${sshPort}-:22`,
    "-device",
    "e1000e,netdev=n0",
  ];
  cdroms.forEach((iso, i) => {
    args.push("-drive", `if=none,id=cd${i},media=cdrom,readonly=on,file=${iso}`);
    args.push("-device", `ide-cd,drive=cd${i},bus=ide.${i + 2}${i === 0 && pressKey ? ",bootindex=0" : ""}`);
  });
  log(`starting ${name}`);
  const child = spawn("qemu-system-x86_64", args, { stdio: ["ignore", "inherit", "inherit"] });
  const exited = new Promise((resolve) => child.once("exit", (code, signal) => resolve({ code, signal })));
  let qmp;
  try {
    qmp = await qmpConnect(qmpPath);
  } catch (error) {
    child.kill("SIGKILL");
    tpm.kill("SIGKILL");
    throw new Error(`QEMU did not start: ${error.message}`, { cause: error });
  }
  let shots = 0;
  const shoot = async (label = "") => {
    const file = join(screens, `${String(shots++).padStart(4, "0")}${label ? `-${label}` : ""}.png`);
    await qmp.execute("screendump", { filename: file, format: "png" }).catch(() => undefined);
    const all = readdirSync(screens)
      .filter((f) => /^\d{4}\.png$/.test(f))
      .sort();
    for (const old of all.slice(0, Math.max(0, all.length - 40))) rmSync(join(screens, old), { force: true });
  };
  const timer = screenEvery ? setInterval(() => void shoot(), screenEvery) : undefined;
  let done = false;
  void exited.then(() => {
    done = true;
    if (timer) clearInterval(timer);
    qmp.close();
    tpm.kill("SIGTERM");
  });
  if (pressKey)
    void (async () => {
      for (let i = 0; i < 80 && !done; i++) {
        await qmp.execute("send-key", { keys: [{ type: "qcode", data: "spc" }] }).catch(() => undefined);
        await delay(500);
      }
    })();
  return {
    qmp,
    shoot,
    exited,
    running: () => !done,
    async waitExit(ms) {
      const result = await Promise.race([exited, delay(ms, undefined, { ref: false })]);
      if (!result) {
        await shoot("timeout");
        child.kill("SIGKILL");
        throw new Error(`${name} did not power off within ${Math.round(ms / 60000)} min`);
      }
      return result;
    },
    async kill() {
      if (done) return;
      child.kill("SIGKILL");
      await exited;
    },
  };
}
