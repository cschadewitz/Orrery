#!/usr/bin/env node
/**
 * Smoke test of a built Orrery server image (docker/server/Dockerfile, #1859), for CI (#1864) and
 * contributors. It needs only the docker CLI and Node:
 *
 *   node tools/docker/smoke.mjs --image orrery-server:X.Y.Z-dev [--skip name,name] [--keep]
 *
 * Each check is named; `--skip` leaves out the ones a local variant cannot pass (say `tini` for
 * a build without it). Later issues add their checks to CHECKS. Every container and volume it
 * makes is named `orrery-smoke-<random>-…` and removed at the end unless `--keep`.
 * Exit status 0 only when every check that ran passed.
 */
import { spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { parseArgs } from "node:util";

const { values } = parseArgs({
  options: {
    image: { type: "string" },
    skip: { type: "string", default: "" },
    keep: { type: "boolean", default: false },
  },
});
if (!values.image) {
  console.error("usage: node tools/docker/smoke.mjs --image IMAGE [--skip name,name] [--keep]");
  process.exit(2);
}
const image = values.image;
const skip = new Set(values.skip.split(",").filter(Boolean));
const prefix = `orrery-smoke-${randomBytes(4).toString("hex")}`;
const made = { containers: [], volumes: [] };

/** docker with ARGS; its stdout, trimmed. Throws with stderr on a non-zero exit. */
function docker(...args) {
  const result = spawnSync("docker", args, { encoding: "utf8", maxBuffer: 64 << 20 });
  if (result.status !== 0)
    throw new Error(`docker ${args.join(" ")} exited ${result.status}: ${(result.stderr || result.stdout).trim()}`);
  return result.stdout.trim();
}

function container(name, ...args) {
  const id = `${prefix}-${name}`;
  made.containers.push(id);
  docker("run", "-d", "--name", id, ...args, image);
  return id;
}

const say = (line) => process.stdout.write(`${line}\n`);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function waitHealthy(id, seconds) {
  const deadline = Date.now() + seconds * 1000;
  let status = "";
  while (Date.now() < deadline) {
    status = docker("inspect", "-f", "{{.State.Status}} {{.State.Health.Status}}", id);
    if (status === "running healthy") return (seconds * 1000 - (deadline - Date.now())) / 1000;
    if (!status.startsWith("running")) break;
    await sleep(500);
  }
  throw new Error(`${id} is "${status}", not healthy within ${seconds}s:\n${logs(id)}`);
}

function logs(id) {
  const result = spawnSync("docker", ["logs", "--tail", "40", id], { encoding: "utf8" });
  return `${result.stdout}${result.stderr}`.trim();
}

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

const inspect = JSON.parse(docker("image", "inspect", image))[0];
const labels = inspect.Config.Labels ?? {};

/** name -> check. Each throws on failure and may return a detail line. */
const CHECKS = {
  async version() {
    const printed = docker("run", "--rm", image, "--version");
    assert(
      printed === labels["org.opencontainers.image.version"],
      `--version printed ${printed}, label says ${labels["org.opencontainers.image.version"]}`,
    );
    return printed;
  },

  async user() {
    assert(inspect.Config.User === "10001:10001", `image USER is ${inspect.Config.User}`);
    const id = docker("run", "--rm", image, "id");
    assert(id.startsWith("uid=10001(orrery) gid=10001(orrery)"), `runs as ${id}`);
    const passwd = docker("run", "--rm", image, "getent", "passwd", "orrery");
    assert(passwd === "orrery:x:10001:10001::/home/orrery:/bin/bash", `passwd entry ${passwd}`);
    return id;
  },

  async bundle() {
    // /opt/orrery is exactly the verified archive: every file at its digest, and nothing more.
    docker("run", "--rm", image, "sha256sum", "-c", "--quiet", "/usr/local/share/orrery-image/bundle.sha256");
    const listed = docker("run", "--rm", image, "sh", "-c", "wc -l < /usr/local/share/orrery-image/bundle.sha256");
    const present = docker("run", "--rm", image, "sh", "-c", "find /opt/orrery -type f | wc -l");
    assert(listed === present, `/opt/orrery holds ${present} files, the bundle ${listed}`);
    const owners = docker("run", "--rm", image, "sh", "-c", "find /opt/orrery ! -user root -o -perm /022 | head -3");
    assert(owners === "", `/opt/orrery has files not root-owned or writable by others: ${owners}`);
    return `${present} files match the verified archive`;
  },

  async labels() {
    for (const key of ["version", "revision", "created", "source", "licenses"])
      assert(labels[`org.opencontainers.image.${key}`], `label org.opencontainers.image.${key} is missing`);
    return `${labels["io.github.cschadewitz.orrery.bundle-trust"]} bundle at ${labels["org.opencontainers.image.revision"]}`;
  },

  async tini() {
    assert(inspect.Config.Entrypoint?.[0] === "/usr/bin/tini", `entrypoint is ${inspect.Config.Entrypoint}`);
    const id = container("tini");
    const pid1 = docker("exec", id, "cat", "/proc/1/comm");
    assert(pid1 === "tini", `PID 1 is ${pid1}`);
    return "tini is PID 1";
  },

  async sandboxTools() {
    // Agents' own sandboxes need root-owned, non-set-user-ID bwrap and unshare in /usr/bin (#1862).
    const modes = docker("run", "--rm", image, "stat", "-c", "%U %A %n", "/usr/bin/bwrap", "/usr/bin/unshare");
    for (const line of modes.split("\n")) assert(/^root -r.xr.xr.x /.test(line), `not root-owned 0755: ${line}`);
    for (const tool of ["git", "ssh"]) docker("run", "--rm", image, "sh", "-c", `command -v ${tool}`);
    return modes.replace(/\n/g, "; ");
  },

  async noCredentials() {
    // Nothing secret in any layer: the state directory ships empty and no ENV carries a token.
    const state = docker("run", "--rm", image, "ls", "-A", "/var/lib/orrery");
    assert(state === "", `the image's /var/lib/orrery is not empty: ${state}`);
    for (const env of inspect.Config.Env ?? [])
      assert(!/TOKEN|SECRET|PASSWORD|API_KEY/i.test(env.split("=")[0]), `image ENV ${env.split("=")[0]}`);
    const history = docker("history", "--no-trunc", "--format", "{{.CreatedBy}}", image);
    assert(!/(TOKEN|SECRET|PASSWORD|API_KEY)=/i.test(history), "a layer's command sets a credential-like variable");
    return "no state, no credential-like ENV or build step";
  },

  async healthy() {
    const id = container("health");
    const seconds = await waitHealthy(id, 30);
    return `healthy after ${seconds.toFixed(1)}s`;
  },

  async reaping() {
    // Agent children that outlive their parent are reaped. The scripted-agent demo runs first;
    // then a known orphan: a short-lived shell starts `sleep` in the background and exits, so
    // the sleep is re-parented to PID 1 (tini). Once it exits it must disappear (be reaped)
    // within the deadline; a zombie that stays is a failure. Polled, never settled by a sleep.
    const id = container("reap");
    await waitHealthy(id, 30);
    docker("exec", id, "orrery", "demo");
    const pid = docker("exec", id, "sh", "-c", "sleep 2 </dev/null >/dev/null 2>&1 & echo $!");
    assert(/^[0-9]+$/.test(pid), `no orphan started: ${pid}`);
    const status = () =>
      docker("exec", id, "sh", "-c", `cat /proc/${pid}/status 2>/dev/null | grep -E '^(State|PPid):' || true`);
    const adopted = status();
    assert(/PPid:\s+1$/m.test(adopted), `the orphan ${pid} was not adopted by PID 1: ${adopted || "already gone"}`);
    const deadline = Date.now() + 15_000;
    let last = adopted;
    while (Date.now() < deadline) {
      last = status();
      if (last === "") break;
      await sleep(250);
    }
    assert(last === "", `orphan ${pid} was not reaped within 15s: ${last.replace(/\n/g, " ")}`);
    const zombies = docker(
      "exec",
      id,
      "sh",
      "-c",
      "grep -l '^State:[[:space:]]*Z' /proc/[0-9]*/status 2>/dev/null || true",
    );
    assert(zombies === "", `zombie processes remain: ${zombies}`);
    return `demo ran; orphan ${pid} adopted by tini and reaped`;
  },

  async stop() {
    const id = container("stop");
    await waitHealthy(id, 30);
    const started = Date.now();
    docker("stop", "-t", "30", id);
    const seconds = (Date.now() - started) / 1000;
    const code = docker("inspect", "-f", "{{.State.ExitCode}}", id);
    assert(seconds < 30, `docker stop took ${seconds}s, the whole grace period`);
    // 0 only: 143 would mean SIGTERM's default action killed the daemon rather than its own
    // clean shutdown.
    assert(code === "0", `exited ${code} on SIGTERM, not 0:\n${logs(id)}`);
    return `stopped in ${seconds.toFixed(1)}s, exit ${code}`;
  },
};

let failed = 0;
try {
  for (const [name, check] of Object.entries(CHECKS)) {
    if (skip.has(name)) {
      say(`- ${name}: skipped`);
      continue;
    }
    try {
      const detail = await check();
      say(`ok ${name}${detail ? `: ${detail}` : ""}`);
    } catch (error) {
      failed += 1;
      say(`FAIL ${name}: ${error instanceof Error ? error.message : String(error)}`);
    }
  }
} finally {
  if (!values.keep) {
    for (const id of made.containers) spawnSync("docker", ["rm", "-f", "-v", id], { stdio: "ignore" });
    for (const volume of made.volumes) spawnSync("docker", ["volume", "rm", "-f", volume], { stdio: "ignore" });
  }
}
say(failed ? `${failed} check(s) failed` : "all checks passed");
process.exit(failed ? 1 : 0);
