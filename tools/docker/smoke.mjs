#!/usr/bin/env node
/**
 * Smoke test of a built Orrery server image (docker/server/Dockerfile, #1859, #1860, #1861), for CI (#1864) and
 * contributors. It needs only the docker CLI and Node:
 *
 *   node tools/docker/smoke.mjs --image orrery-server:X.Y.Z-dev [--skip name,name | --only name,name] [--keep]
 *     [--logs DIR] [--upgrade-from IMAGE] [--rust-daemon]
 *
 * Each check is named; `--skip` leaves out the ones a local variant cannot pass (say `tini` for
 * a build without it). Later issues add their checks to CHECKS. Every container and volume it
 * makes is named `orrery-smoke-<random>-…` and removed at the end unless `--keep`. `--logs DIR`
 * writes each container's log to DIR/<container>.log first, for CI to keep as an artifact (#1864).
 * `--upgrade-from IMAGE` (#1866) runs the `upgrade` check: IMAGE (the previous minor's published
 * image) on new volumes, then this image on the same volumes; without it that check is skipped.
 * `--rust-daemon` runs every container of the image under test with the Rust daemon that it carries
 * (`build-image.sh --rust-daemon`; the incubating flag `rust-daemon`, #2519).
 * Exit status 0 only when every check that ran passed.
 */
import { spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { parseArgs } from "node:util";

const { values } = parseArgs({
  options: {
    image: { type: "string" },
    skip: { type: "string", default: "" },
    keep: { type: "boolean", default: false },
    logs: { type: "string" },
    only: { type: "string", default: "" },
    "upgrade-from": { type: "string" },
    "rust-daemon": { type: "boolean", default: false },
  },
});
if (!values.image || (values.skip && values.only)) {
  console.error(
    "usage: node tools/docker/smoke.mjs --image IMAGE [--skip name,name | --only name,name] [--keep] [--logs DIR] [--upgrade-from IMAGE] [--rust-daemon]",
  );
  process.exit(2);
}
const image = values.image;
const skip = new Set(values.skip.split(",").filter(Boolean));
const only = new Set(values.only.split(",").filter(Boolean));
const prefix = `orrery-smoke-${randomBytes(4).toString("hex")}`;
const made = { containers: [], volumes: [] };

/** ARGS of docker, with what turns the Rust daemon on when they run the image under test. */
function forDaemon(args) {
  if (!values["rust-daemon"] || args[0] !== "run" || !args.includes(image)) return args;
  const on = ["ORRERY_INCUBATING=docker-images,rust-daemon", "ORRERY_DAEMON_IMPL=rust"];
  return ["run", ...on.flatMap((variable) => ["-e", variable]), ...args.slice(1)];
}

/** docker with ARGS; its stdout, trimmed. Throws with stderr on a non-zero exit. */
function docker(...args) {
  const result = spawnSync("docker", forDaemon(args), { encoding: "utf8", maxBuffer: 64 << 20 });
  if (result.status !== 0)
    throw new Error(`docker ${args.join(" ")} exited ${result.status}: ${(result.stderr || result.stdout).trim()}`);
  return result.stdout.trim();
}

/** docker with ARGS, expected perhaps to fail: its exit status and all it printed. */
function attempt(...args) {
  return attemptWithin(0, ...args);
}

/** attempt(), given up after SECONDS (0: never), with status null: for a start that should be
 *  refused at once but could block instead (say, opening a FIFO). */
function attemptWithin(seconds, ...args) {
  const result = spawnSync("docker", forDaemon(args), {
    encoding: "utf8",
    maxBuffer: 64 << 20,
    timeout: seconds ? seconds * 1000 : undefined,
  });
  return { status: result.status, out: `${result.stdout}${result.stderr}`.trim() };
}

/** A container run in the foreground that must end by itself (a refused start): ARGS, stopped after SECONDS. */
function attemptRun(name, seconds, ...args) {
  const id = `${prefix}-${name}`;
  made.containers.push(id);
  const result = spawnSync("docker", forDaemon(["run", "--name", id, ...args]), {
    encoding: "utf8",
    maxBuffer: 64 << 20,
    timeout: seconds * 1000,
  });
  const out = `${result.stdout}${result.stderr}`.trim();
  if (result.error) return { status: null, out: `still running after ${seconds}s: ${out}` };
  return { status: result.status, out };
}

/** A new named volume, removed at the end. */
function volume(name) {
  const id = `${prefix}-${name}`;
  made.volumes.push(id);
  docker("volume", "create", id);
  return id;
}

/** The three volumes of #1860, new and empty, as `-v` arguments. */
function stateVolumes(name) {
  return [
    ["-v", `${volume(`${name}-state`)}:/var/lib/orrery`],
    ["-v", `${volume(`${name}-workspaces`)}:/workspaces`],
    ["-v", `${volume(`${name}-home`)}:/home/orrery`],
  ].flat();
}

/** A one-off container as root on VOLUME at /var/lib/orrery, to set up a bad state directory;
 *  what it printed. */
function asRoot(volumeName, script) {
  return docker(
    "run",
    "--rm",
    "--user",
    "0",
    "--entrypoint",
    "sh",
    "-v",
    `${volumeName}:/var/lib/orrery`,
    image,
    "-c",
    script,
  );
}

function container(name, ...args) {
  return containerOf(image, name, ...args);
}

/**
 * `auth list` in container ID without the daemon's own local credentials: every start revokes the
 * last one and issues another (packages/daemon/src/auth/bootstrap.ts), upgrade or not.
 */
function issuedCredentials(id) {
  return docker("exec", id, "orrery", "auth", "list")
    .split("\n")
    .filter((line) => !/^\S+ local-owner .* label=local client bootstrap$/.test(line))
    .join("\n");
}

/** A detached, named container of REF (another image than the one under test, for `upgrade`). */
function containerOf(ref, name, ...args) {
  const id = `${prefix}-${name}`;
  made.containers.push(id);
  docker("run", "-d", "--name", id, ...args, ref);
  return id;
}

/** Every entry under DIR in the container's /var/lib/orrery volume, with size and mtime: what a refused start must leave alone. */
function listing(volumeName, dir = "/var/lib/orrery") {
  return docker(
    "run",
    "--rm",
    "--entrypoint",
    "sh",
    "-v",
    `${volumeName}:/var/lib/orrery`,
    image,
    "-c",
    `find ${dir} -printf '%p %y %s %T@\\n' | sort`,
  );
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

/** All of a container's log, over every start. */
function allLogs(id) {
  const result = spawnSync("docker", ["logs", id], { encoding: "utf8", maxBuffer: 64 << 20 });
  return `${result.stdout}${result.stderr}`;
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
    // #1866: the protocol and store epoch, as the bundle's own release-compatibility.json says.
    const compatibility = JSON.parse(docker("run", "--rm", image, "cat", "/opt/orrery/release-compatibility.json"));
    const protocol = `${compatibility.protocol.major}.${compatibility.protocol.minor}`;
    assert(
      labels["io.github.cschadewitz.orrery.protocol"] === protocol,
      `label protocol is ${labels["io.github.cschadewitz.orrery.protocol"]}, the bundle says ${protocol}`,
    );
    assert(
      labels["io.github.cschadewitz.orrery.store-epoch"] === compatibility.storeEpoch,
      `label store-epoch is ${labels["io.github.cschadewitz.orrery.store-epoch"]}, the bundle says ${compatibility.storeEpoch}`,
    );
    return `${labels["io.github.cschadewitz.orrery.bundle-trust"]} bundle at ${labels["org.opencontainers.image.revision"]}, protocol ${protocol}, store ${compatibility.storeEpoch}`;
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
    // The Rust daemon takes the place of the Node process that starts it.
    const programs = docker("exec", id, "sh", "-c", "readlink /proc/[0-9]*/exe || true").split("\n");
    const daemon = values["rust-daemon"] ? "/opt/orrery/orrery-daemon" : "/opt/orrery/runtime/bin/node";
    assert(programs.includes(daemon), `the daemon is not ${daemon}: ${programs.join(", ")}`);
    return `healthy after ${seconds.toFixed(1)}s, served by ${daemon}`;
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
    // Every exited process is a zombie for the moment before its parent waits for it, and the health
    // probe exits on a timer, so one look can catch one that is about to go. A process nobody reaps
    // is there at every look: one empty look within the deadline proves there is none.
    const zombies = () =>
      docker("exec", id, "sh", "-c", "grep -l '^State:[[:space:]]*Z' /proc/[0-9]*/status 2>/dev/null || true");
    const settled = Date.now() + 15_000;
    let remaining = zombies();
    while (remaining !== "" && Date.now() < settled) {
      await sleep(250);
      remaining = zombies();
    }
    assert(remaining === "", `zombie processes remain after 15s: ${remaining.replace(/\n/g, " ")}`);
    return `demo ran; orphan ${pid} adopted by tini and reaped`;
  },

  async standIn() {
    // #1864: an agent run in the container, hardened as compose.yaml runs it: the scripted
    // stand-in agent drives `orrery demo`'s workflow end to end with no model and no network.
    const run = attempt(
      "run",
      "--rm",
      "--read-only",
      "--tmpfs",
      "/tmp:rw,nosuid,nodev,size=512m,mode=1777",
      "--cap-drop",
      "ALL",
      "--security-opt",
      "no-new-privileges:true",
      "--network",
      "none",
      ...stateVolumes("standin"),
      image,
      "orrery",
      "demo",
      "--quiet",
    );
    assert(run.status === 0, `orrery demo exited ${run.status}:\n${run.out.slice(-3000)}`);
    const items = run.out.slice(run.out.indexOf("work items:"));
    assert(run.out.includes("work items:") && !/\bfailed\b/.test(items), `orrery demo's work items:\n${items}`);
    return `the scripted agent's demo passed read-only, no capabilities, no network (${
      items.split("\n").filter((line) => /run=/.test(line)).length
    } work items)`;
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
  async volumes() {
    // Three empty named volumes: a working config is written once, the daemon starts, a credential
    // issued through `docker exec` authenticates a CLI client, and all of it survives a restart.
    const id = container("volumes", ...stateVolumes("volumes"));
    await waitHealthy(id, 30);
    const config = docker("exec", id, "cat", "/var/lib/orrery/orrery.config.yaml");
    assert(/^ {2}root: \/workspaces$/m.test(config), `the generated config's workspace root:\n${config}`);
    const modes = docker("exec", id, "sh", "-c", "cd /var/lib/orrery && stat -c '%a %U %n' auth auth/*");
    for (const line of modes.split("\n")) {
      const [mode, owner, path] = line.split(" ");
      assert(owner === "orrery", `${path} is owned by ${owner}`);
      assert(mode === (path === "auth" ? "700" : "600"), `${path} is mode ${mode}`);
    }
    const expires = new Date(Date.now() + 86_400_000).toISOString();
    docker(
      "exec",
      id,
      "sh",
      "-c",
      `umask 077; orrery auth issue smoke --preset client --expires-at ${expires} | sed -n 2p > /tmp/smoke.token`,
    );
    const cli = (file) => attempt("exec", "-w", "/", "-e", `ORRERY_DAEMON_TOKEN_FILE=${file}`, id, "orrery", "agents");
    assert(
      cli("/tmp/smoke.token").status === 0,
      `the issued credential does not authenticate: ${cli("/tmp/smoke.token").out}`,
    );
    docker("exec", id, "sh", "-c", "t=$(cat /tmp/smoke.token); printf '%sX\\n' \"${t%?}\" > /tmp/wrong.token");
    const wrong = cli("/tmp/wrong.token");
    assert(wrong.status !== 0 && /AUTH_INVALID/.test(wrong.out), `a wrong token was not refused: ${wrong.out}`);
    const token = docker("exec", id, "cat", "/tmp/smoke.token");
    docker("restart", "-t", "30", id);
    await waitHealthy(id, 30);
    assert(docker("exec", id, "cat", "/var/lib/orrery/orrery.config.yaml") === config, "the config changed on restart");
    assert(cli("/tmp/smoke.token").status === 0, "the issued credential no longer authenticates after a restart");
    for (const [where, text] of [
      ["docker inspect", docker("inspect", id)],
      ["the logs", logs(id)],
    ])
      assert(!text.includes(token.split(".").pop()), `the token appears in ${where}`);
    return "config written once, auth/ 0700 with 0600 files, credential issued, survives restart";
  },

  async secondWriter() {
    const volumes = stateVolumes("writers");
    const first = container("writer-1", ...volumes);
    await waitHealthy(first, 30);
    const second = attempt("run", "--rm", ...volumes, image);
    assert(
      second.status === 78 && /exactly one writer/.test(second.out),
      `a second container on the state volume: ${second.out}`,
    );
    assert(
      docker("inspect", "-f", "{{.State.Health.Status}}", first) === "healthy",
      "the first container is no longer healthy",
    );
    return "the second container refused; the first kept serving";
  },

  async wrongOwner() {
    // A state directory owned by another uid, or writable by group or others, refuses to start,
    // names the fix and writes nothing. (A volume that is still empty takes the image's owner.)
    const results = [];
    for (const [name, script, message] of [
      ["owner", "touch /var/lib/orrery/keep && chown 0:0 /var/lib/orrery", "is owned by uid 0"],
      ["mode", "touch /var/lib/orrery/keep && chmod 0770 /var/lib/orrery", "writable by group or others"],
    ]) {
      const state = volume(`bad-${name}`);
      asRoot(state, script);
      const run = attempt("run", "--rm", "-v", `${state}:/var/lib/orrery`, image);
      assert(
        run.status === 78 && run.out.includes(message) && run.out.includes("chown 10001:10001"),
        `${name}: ${run.out}`,
      );
      const left = docker(
        "run",
        "--rm",
        "--user",
        "0",
        "--entrypoint",
        "ls",
        "-v",
        `${state}:/var/lib/orrery`,
        image,
        "-A",
        "/var/lib/orrery",
      );
      assert(left === "keep", `${name}: the refused start wrote ${left}`);
      results.push(name);
    }
    return `refused ${results.join(" and ")}, wrote nothing`;
  },

  async namedUser() {
    for (const user of ["4242:4242", "0"]) {
      const run = attempt("run", "--rm", "--user", user, image);
      assert(run.status === 78 && run.out.includes("--user 10001:10001"), `--user ${user}: ${run.out}`);
    }
    return "an unnamed uid and root are refused, naming --user 10001:10001";
  },

  async mountedConfig() {
    // An operator's own config, bind-mounted, is byte-identical after any number of starts.
    const dir = mkdtempSync(join(tmpdir(), "orrery-smoke-config-"));
    try {
      const file = join(dir, "orrery.config.yaml");
      const text =
        "# mounted by the smoke test\nversion: 1\nstoreDir: .orrery\nworkspace:\n  provider: local\n  root: /workspaces\nworkflows: []\n";
      writeFileSync(file, text, { mode: 0o644 });
      const id = container(
        "mounted",
        ...stateVolumes("mounted"),
        "-v",
        `${file}:/var/lib/orrery/orrery.config.yaml:ro`,
      );
      await waitHealthy(id, 30);
      docker("restart", "-t", "30", id);
      await waitHealthy(id, 30);
      assert(readFileSync(file, "utf8") === text, "the mounted config changed");
      return "unchanged after two starts";
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
  async agents() {
    // #1861: agents come from the image's pinned lock onto orrery-home, never from the image.
    const installed = docker(
      "run",
      "--rm",
      "--entrypoint",
      "sh",
      image,
      "-c",
      "ls -A ~/.local/share 2>/dev/null || true",
    );
    assert(installed === "", `the image ships agent files: ${installed}`);
    if (inspect.Architecture !== "amd64") {
      const run = attempt("run", "--rm", image, "orrery-agents", "install", "codex");
      assert(
        run.status === 3 && /unavailable for linux-arm64/.test(run.out),
        `install on ${inspect.Architecture}: ${run.out}`,
      );
      const status = docker("run", "--rm", image, "orrery-agents", "status");
      assert(/"unavailable": "Codex is unavailable/.test(status), `status on ${inspect.Architecture}: ${status}`);
      return `every agent reported unavailable on ${inspect.Architecture}`;
    }
    // First start with ORRERY_DOCKER_AGENTS installs Codex (from the npm registry) and configures it.
    const volumes = stateVolumes("agents");
    const id = container("agents", ...volumes, "-e", "ORRERY_DOCKER_AGENTS=codex");
    await waitHealthy(id, 300);
    const config = docker("exec", id, "cat", "/var/lib/orrery/orrery.config.yaml");
    assert(/^ {2}- id: codex$/m.test(config) && /CODEX_HOME: \/home\/orrery\//.test(config), `config:\n${config}`);
    const status = () => {
      const line = docker("exec", id, "orrery-agents", "status")
        .split("\n")
        .find((l) => l.includes('"status"'));
      return JSON.parse(line.slice(line.indexOf("{"))).status.find((a) => a.agent === "codex");
    };
    const first = status();
    assert(first.versions.length === 1 && first.signedIn === "no", `codex status: ${JSON.stringify(first)}`);
    const profile = docker("exec", id, "sh", "-c", "stat -c %a ~/.local/share/orrery-server/agents/codex/home");
    assert(profile === "700", `the Codex profile is mode ${profile}`);
    // The installed agent runs under the daemon: its ACP handshake reaches Codex, which says it is
    // not signed in rather than failing to start.
    const ping = attempt("exec", id, "orrery", "ping", "codex");
    assert(/Authentication required|codex-acp/i.test(ping.out), `orrery ping codex: ${ping.out}`);
    // A new container on the same volumes (compose down and up, or a new image) keeps the install.
    docker("rm", "-f", id);
    const again = container("agents-again", ...volumes);
    await waitHealthy(again, 30);
    const kept = JSON.parse(
      docker("exec", again, "orrery-agents", "status")
        .split("\n")
        .find((l) => l.includes('"status"'))
        .replace(/^orrery-agents: /, ""),
    ).status.find((a) => a.agent === "codex");
    assert(kept.versions[0] === first.versions[0], `after a new container: ${JSON.stringify(kept)}`);
    return `codex ${first.versions[0]} installed at first start, configured, kept across containers`;
  },

  async storeFormat() {
    // #1866: a store from an older Orrery (here an unmarked one with data, which this Orrery
    // never adopts) is carried forward once, with a backup; ORRERY_DOCKER_CARRY_FORWARD=0 refuses
    // instead. A store a newer Orrery wrote is refused before anything is written, and the
    // restore command the refusal prints brings back the backup.
    const volumes = stateVolumes("format");
    const state = volumes[1].split(":")[0];
    const store = "/var/lib/orrery/.orrery";
    const sh = (script) => docker("run", "--rm", "--entrypoint", "sh", ...volumes, image, "-c", script);
    sh(`mkdir -m 0700 -p ${store}/runs`);
    const optOut = attempt("run", "--rm", ...volumes, "-e", "ORRERY_DOCKER_CARRY_FORWARD=0", image);
    assert(
      optOut.status === 78 &&
        optOut.out.includes("ORRERY_DOCKER_CARRY_FORWARD=0") &&
        optOut.out.includes("carry-forward"),
      `with ORRERY_DOCKER_CARRY_FORWARD=0: ${optOut.out}`,
    );
    assert(sh(`ls -A ${store}`) === "runs", `the opted-out start wrote into the store: ${sh(`ls -A ${store}`)}`);

    const id = container("format", ...volumes);
    await waitHealthy(id, 60);
    const backups = sh(`ls ${store}/format-backups`);
    assert(/^\S+-from-unmarked$/.test(backups), `format-backups/ holds ${backups || "nothing"}`);
    docker("restart", "-t", "30", id);
    await waitHealthy(id, 60);
    const carried = (allLogs(id).match(/carrying it forward once/g) ?? []).length;
    assert(carried === 1, `carried forward ${carried} times over two starts:\n${logs(id)}`);
    docker("stop", "-t", "30", id);

    // What a newer Orrery leaves: its marker, in a format this one does not know.
    sh(
      `sed -i 's/"epoch": "[^"]*"/"epoch": "smoke-future-v99"/; s/"writtenBy": "[^"]*"/"writtenBy": "99.0.0"/' ${store}/store-format.json`,
    );
    const before = listing(state);
    const newer = attemptRun("format-newer", 60, ...volumes, image);
    assert(
      newer.status === 78 &&
        newer.out.includes("newer than this Orrery can open") &&
        newer.out.includes(`${store}/format-backups/${backups}`),
      `a store from a newer Orrery: ${newer.out}`,
    );
    assert(listing(state) === before, "the refused start changed the state volume");
    const restore = newer.out.match(/--entrypoint sh orrery -c '([^']+)'/);
    assert(restore, `the refusal prints no restore command:\n${newer.out}`);
    sh(restore[1]);
    const back = container("format-restored", ...volumes);
    await waitHealthy(back, 60);
    return `carried forward once (backup ${backups}), opt-out refused, a newer store refused unchanged and restored by the printed command`;
  },

  async upgrade() {
    // #1866: the previous minor's published image, then this one, on the same volumes. The
    // credential, the agent sign-in on orrery-home and the runs are kept; when the store epochs
    // differ the store is carried forward exactly once with a backup, and the older image then
    // refuses it without writing anything.
    const from = values["upgrade-from"];
    if (!from) return "skipped: no --upgrade-from image";
    if (attempt("image", "inspect", from).status !== 0) docker("pull", from);
    const fromLabels = JSON.parse(docker("image", "inspect", from))[0].Config.Labels ?? {};
    const volumes = stateVolumes("upgrade");
    const state = volumes[1].split(":")[0];
    const old = containerOf(from, "upgrade-old", ...volumes);
    await waitHealthy(old, 60);
    const expires = new Date(Date.now() + 86_400_000).toISOString();
    docker(
      "exec",
      old,
      "sh",
      "-c",
      `umask 077; orrery auth issue smoke-upgrade --preset client --expires-at ${expires} | sed -n 2p > ~/.smoke-upgrade.token` +
        " && mkdir -p ~/.codex && printf 'signed in before the upgrade\\n' > ~/.codex/auth.json",
    );
    const runs = docker("exec", old, "orrery", "runs");
    const credentials = issuedCredentials(old);
    assert(credentials.includes(" smoke-upgrade "), `auth list does not name the issued credential: ${credentials}`);
    docker("stop", "-t", "30", old);

    const id = container("upgrade-new", ...volumes);
    await waitHealthy(id, 60);
    // Compared before the credential is used, which may record when it was last used.
    const kept = issuedCredentials(id);
    assert(kept === credentials, `the credentials changed:\n${credentials}\nafter the upgrade:\n${kept}`);
    const cli = attempt(
      "exec",
      "-w",
      "/",
      "-e",
      "ORRERY_DAEMON_TOKEN_FILE=/home/orrery/.smoke-upgrade.token",
      id,
      "orrery",
      "agents",
    );
    assert(cli.status === 0, `the credential issued by ${from} does not authenticate: ${cli.out}`);
    assert(docker("exec", id, "orrery", "runs") === runs, "the runs changed");
    assert(
      docker("exec", id, "cat", "/home/orrery/.codex/auth.json") === "signed in before the upgrade",
      "the agent sign-in on orrery-home was not kept",
    );
    docker("restart", "-t", "30", id);
    await waitHealthy(id, 60);
    const carried = (allLogs(id).match(/carrying it forward once/g) ?? []).length;
    const fromEpoch = fromLabels["io.github.cschadewitz.orrery.store-epoch"];
    const epoch = labels["io.github.cschadewitz.orrery.store-epoch"];
    if (fromEpoch && fromEpoch === epoch) {
      assert(carried === 0, `the same store epoch (${epoch}) was carried forward:\n${logs(id)}`);
      return `${from} -> this image, store ${epoch} opened in place; credential, runs and sign-in kept`;
    }
    if (!carried) {
      assert(!fromEpoch, `store ${fromEpoch} -> ${epoch} was not carried forward:\n${logs(id)}`);
      return `${from} (no store-epoch label) -> this image opened in place; credential, runs and sign-in kept`;
    }
    assert(carried === 1, `carried forward ${carried} times over two starts:\n${logs(id)}`);
    const backup = allLogs(id).match(/backup in (\S+)/)?.[1];
    assert(backup, `no backup named in the logs:\n${logs(id)}`);
    docker("stop", "-t", "30", id);
    const before = listing(state);
    const back = attemptRun("upgrade-back", 60, ...volumes, from);
    assert(
      back.status !== 0 && back.out.includes("newer than this Orrery can open") && back.out.includes(backup),
      `${from} on the carried store: ${back.out}`,
    );
    assert(listing(state) === before, `${from} changed the state volume while refusing it`);
    return `${from} -> this image: store ${fromEpoch ?? "?"} -> ${epoch} carried forward once (backup ${backup}); credential, runs and sign-in kept; ${from} then refused it, unchanged`;
  },

  async configRace() {
    // A config that appears between the entrypoint's missing-file check and its publication is
    // never replaced: a fixture `ln`, first on PATH, makes the entry the way an operator restoring
    // a config would, then runs the real ln. A regular file is kept byte for byte and served; a
    // directory is kept and the start refused. No temporary file is left either way.
    const dir = mkdtempSync(join(tmpdir(), "orrery-smoke-race-"));
    try {
      chmodSync(dir, 0o755);
      const text =
        "# restored by the smoke test\nversion: 1\nstoreDir: .orrery\nworkspace:\n  provider: local\n  root: /workspaces\nworkflows: []\n";
      writeFileSync(join(dir, "config.yaml"), text, { mode: 0o644 });
      const fixture = (make) =>
        writeFileSync(join(dir, "ln"), `#!/bin/sh\n${make}\nexec /usr/bin/ln "$@"\n`, { mode: 0o755 });
      const run = [
        "-v",
        `${dir}:/fixture:ro`,
        "-e",
        "PATH=/fixture:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
      ];
      const temporary = (state) =>
        asRoot(state, "ls -A /var/lib/orrery | grep -c '^\\.orrery\\.config\\.yaml\\.' || true");

      fixture("cat /fixture/config.yaml > /var/lib/orrery/orrery.config.yaml");
      const volumes = stateVolumes("race");
      const id = container("race", ...volumes, ...run);
      await waitHealthy(id, 30);
      assert(
        docker("exec", id, "cat", "/var/lib/orrery/orrery.config.yaml") === text.trim(),
        "the config that appeared was not kept as it was",
      );
      assert(
        /appeared while one was being written; kept it/.test(logs(id)),
        `no word of the kept config:\n${logs(id)}`,
      );
      docker("rm", "-f", id);
      assert(temporary(volumes[1].split(":")[0]) === "0", "a temporary config file was left");

      fixture("mkdir /var/lib/orrery/orrery.config.yaml");
      const state = volume("race-dir-state");
      const refused = attempt("run", "--rm", "-v", `${state}:/var/lib/orrery`, ...run, image);
      assert(
        refused.status === 78 && /is not a regular file/.test(refused.out),
        `a directory that appeared: ${refused.out}`,
      );
      assert(
        asRoot(
          state,
          "find /var/lib/orrery/orrery.config.yaml -mindepth 1 | wc -l; test -d /var/lib/orrery/orrery.config.yaml && echo kept",
        ) === "0\nkept",
        "the directory that appeared was not kept as it was",
      );
      assert(temporary(state) === "0", "a temporary config file was left");
      return "a regular file that appeared is kept and served; a directory is kept and refused";
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },

  async lockEntry() {
    // The one-writer lock is the state directory's own: a restored volume holding odd entries
    // (here under the name an earlier draft locked: a symlink to a file, a FIFO, a directory)
    // starts normally, and none of them is opened, followed or changed.
    const look = "cd /var/lib/orrery && stat -c '%n %F %h %u %a %s %Y' keep .orrery-image.lock && cat keep";
    const results = [];
    for (const [name, script] of [
      ["symlink", "ln -s keep .orrery-image.lock && chown -h 10001:10001 .orrery-image.lock"],
      ["fifo", "mkfifo -m 0600 .orrery-image.lock && chown 10001:10001 .orrery-image.lock"],
      ["directory", "mkdir -m 0700 .orrery-image.lock && chown 10001:10001 .orrery-image.lock"],
    ]) {
      const state = volume(`lock-${name}`);
      asRoot(
        state,
        `cd /var/lib/orrery && printf 'keep\\n' > keep && chmod 0600 keep && chown 10001:10001 keep && ${script}`,
      );
      const before = asRoot(state, look);
      const id = container(`lock-${name}`, "-v", `${state}:/var/lib/orrery`);
      await waitHealthy(id, 60);
      const second = attemptWithin(120, "run", "--rm", "-v", `${state}:/var/lib/orrery`, image);
      assert(
        second.status === 78 && /exactly one writer/.test(second.out),
        `${name}: a second container on the volume: ${second.out}`,
      );
      docker("rm", "-f", id);
      assert(asRoot(state, look) === before, `${name}: the start changed ${before}\nto\n${asRoot(state, look)}`);
      results.push(name);
    }
    return `started beside a ${results.join(", a ")} entry, none touched; the directory lock refused a second writer`;
  },
};

let failed = 0;
for (const name of [...skip, ...only])
  if (!(name in CHECKS)) {
    console.error(`smoke: no check named ${name}`);
    process.exit(2);
  }
try {
  for (const [name, check] of Object.entries(CHECKS)) {
    if (skip.has(name) || (only.size && !only.has(name))) {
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
  if (values.logs) {
    mkdirSync(values.logs, { recursive: true });
    for (const id of made.containers) {
      const result = spawnSync("docker", ["logs", "--timestamps", id], { encoding: "utf8", maxBuffer: 64 << 20 });
      writeFileSync(join(values.logs, `${id}.log`), `${result.stdout ?? ""}${result.stderr ?? ""}`);
    }
  }
  if (!values.keep) {
    for (const id of made.containers) spawnSync("docker", ["rm", "-f", "-v", id], { stdio: "ignore" });
    for (const volume of made.volumes) spawnSync("docker", ["volume", "rm", "-f", volume], { stdio: "ignore" });
  }
}
say(failed ? `${failed} check(s) failed` : "all checks passed");
process.exit(failed ? 1 : 0);
