/**
 * QEMU/KVM, QMP and SSH helpers for the Windows power-cut test (#947). The VM is Windows Server
 * 2025 (Server Core) built by build-image.mjs: legacy BIOS, its system disk on SATA, the data disk
 * under test on NVMe (Windows' inbox driver, with a volatile write cache that Windows flushes), and
 * an e1000e NIC on QEMU's user network with SSH forwarded to 127.0.0.1.
 */
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, rmSync } from "node:fs";
import { createConnection } from "node:net";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

export const log = (...parts) =>
  process.stdout.write(
    [
      `[${new Date().toISOString().slice(11, 19)}]`,
      ...parts.map((p) => (typeof p === "string" ? p : JSON.stringify(p))),
    ].join(" ") + "\n",
  );

/** Run a command; throw with its output when it fails. */
export function run(command, args, options = {}) {
  const result = spawnSync(command, args, { encoding: "utf8", maxBuffer: 64 << 20, ...options });
  if (result.error) throw result.error;
  if (result.status !== 0 && !options.allowFailure)
    throw new Error(
      `${command} ${args.join(" ")} exited ${result.status}\n${result.stdout ?? ""}\n${result.stderr ?? ""}`,
    );
  return result;
}

/** A minimal QMP client: one command at a time, events ignored. */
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
  await next(); // greeting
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
 * Start the VM. `data` is the disk under test: `{ blockdev }` (a -blockdev JSON object whose
 * node-name is "data") attached as an NVMe disk. `cdroms` are ISO paths; `bootOnce` boots the
 * first CD once (the install). Screenshots go to `screens` every `screenEvery` ms.
 */
export async function startVm({
  name,
  work,
  os,
  data,
  cdroms = [],
  bootOnce = false,
  sshPort = 2222,
  screenEvery = 30_000,
}) {
  const qmpPath = join(work, `${name}.qmp`);
  rmSync(qmpPath, { force: true });
  const screens = join(work, "screens", name);
  mkdirSync(screens, { recursive: true });
  const args = [
    "-name",
    name,
    "-machine",
    "q35,accel=kvm",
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
    `if=none,id=os,file=${os},format=qcow2,cache=writeback,discard=unmap`,
    "-device",
    "ide-hd,drive=os,bus=ide.0,bootindex=1",
    "-netdev",
    `user,id=n0,hostfwd=tcp:127.0.0.1:${sshPort}-:22`,
    "-device",
    "e1000e,netdev=n0",
  ];
  cdroms.forEach((iso, i) => {
    args.push("-drive", `if=none,id=cd${i},media=cdrom,readonly=on,file=${iso}`);
    args.push("-device", `ide-cd,drive=cd${i},bus=ide.${i + 2}${bootOnce && i === 0 ? ",bootindex=0" : ""}`);
  });
  if (data) {
    args.push("-blockdev", JSON.stringify(data.blockdev));
    args.push("-device", "nvme,serial=orrerydata,drive=data");
  }
  log(`starting ${name}`);
  const child = spawn("qemu-system-x86_64", args, { stdio: ["ignore", "inherit", "inherit"] });
  const exited = new Promise((resolve) => child.once("exit", (code, signal) => resolve({ code, signal })));
  let qmp;
  try {
    qmp = await qmpConnect(qmpPath);
  } catch (error) {
    child.kill("SIGKILL");
    throw new Error(`QEMU did not start: ${error.message}`, { cause: error });
  }
  let shots = 0;
  const shoot = async (label = "") => {
    const file = join(screens, `${String(shots++).padStart(4, "0")}${label ? `-${label}` : ""}.png`);
    await qmp.execute("screendump", { filename: file, format: "png" }).catch(() => undefined);
    // Keep the last 40 regular shots.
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
  });
  return {
    qmp,
    shoot,
    exited,
    running: () => !done,
    /** Wait for the guest to power itself off. */
    async waitExit(ms) {
      const result = await Promise.race([exited, delay(ms).then(() => undefined)]);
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

/** SSH into the guest, multiplexed over one connection per user. */
export function sshClient({ key, port = 2222, controlDir }) {
  mkdirSync(controlDir, { recursive: true });
  const base = (user) => [
    "-i",
    key,
    "-p",
    String(port),
    "-o",
    "StrictHostKeyChecking=no",
    "-o",
    "UserKnownHostsFile=/dev/null",
    "-o",
    "LogLevel=ERROR",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=10",
    "-o",
    "ServerAliveInterval=15",
    "-o",
    `ControlPath=${join(controlDir, `${user}.sock`)}`,
  ];
  /**
   * One background master connection per user, started with its output detached: a master that
   * `ControlMaster=auto` forks would keep the first command's pipes open, and spawnSync would wait
   * for it. Commands use the master while it lives (`ControlMaster=no`) and connect directly when
   * it does not, as after the VM restarts.
   */
  const masters = new Map();
  const master = (user) => {
    const existing = masters.get(user);
    if (existing && existing.exitCode === null) return;
    const child = spawn("ssh", [...base(user), "-o", "ControlMaster=yes", "-N", `${user}@127.0.0.1`], {
      stdio: "ignore",
    });
    child.on("error", () => undefined);
    masters.set(user, child);
  };
  const scpBase = (user) => [...base(user).map((a) => (a === "-p" ? "-P" : a)), "-o", "ControlMaster=no"];
  /** Run PowerShell `script` as `user`; returns { status, stdout, stderr }. */
  const ps = (user, script, { timeout = 300_000 } = {}) => {
    const encoded = Buffer.from(`$ProgressPreference = 'SilentlyContinue'\n${script}`, "utf16le").toString("base64");
    const result = spawnSync(
      "ssh",
      [
        ...base(user),
        "-o",
        "ControlMaster=no",
        `${user}@127.0.0.1`,
        `powershell.exe -NoProfile -NonInteractive -EncodedCommand ${encoded}`,
      ],
      { encoding: "utf8", timeout, maxBuffer: 64 << 20 },
    );
    return {
      status: result.error ? -1 : result.status,
      stdout: result.stdout ?? "",
      stderr: (result.stderr ?? "") + (result.error ? String(result.error) : ""),
    };
  };
  return {
    ps,
    /** Like `ps`, but throws on a non-zero exit. */
    must(user, script, options) {
      const result = ps(user, script, options);
      if (result.status !== 0)
        throw new Error(`as ${user}: exit ${result.status}\n${script}\n${result.stdout}\n${result.stderr}`);
      return result.stdout;
    },
    copy(user, local, remote) {
      run("scp", [...scpBase(user), "-r", local, `${user}@127.0.0.1:${remote}`], { timeout: 600_000 });
    },
    fetch(user, remote, local) {
      run("scp", [...scpBase(user), `${user}@127.0.0.1:${remote}`, local], { timeout: 120_000 });
    },
    async wait(vm, ms) {
      const until = Date.now() + ms;
      let lastError = "";
      while (Date.now() < until) {
        if (!vm.running()) throw new Error("the VM stopped while waiting for SSH");
        const probe = ps("Administrator", "'ready'", { timeout: 30_000 });
        lastError = probe.stderr.trim() || `exit ${probe.status}`;
        if (probe.stdout.includes("ready")) {
          master("Administrator");
          master("orrery");
          await delay(2000);
          return;
        }
        await delay(5000);
      }
      await vm.shoot("no-ssh");
      throw new Error(`no SSH within ${Math.round(ms / 60000)} min; last attempt: ${lastError}`);
    },
    close() {
      for (const child of masters.values()) child.kill();
      masters.clear();
    },
  };
}
