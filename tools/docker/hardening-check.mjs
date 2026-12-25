#!/usr/bin/env node
/**
 * Check a built Orrery server image under the hardened compose file (#1862) and through the
 * Caddy sidecar (#1863). For CI (.github/workflows/docker-hardening.yml) and contributors; it
 * needs the docker CLI with compose, openssl, curl and Node:
 *
 *   node tools/docker/hardening-check.mjs --image orrery-server:X.Y.Z-dev
 *     [--apparmor] [--sandbox available|unavailable|any] [--caddy required|skip] [--rust-daemon] [--keep]
 *
 * `--caddy required` (the default) is the end-to-end check of a combined tree: an image whose
 * `orrery serve` has no `--proxy-socket` (#1863's daemon change) fails it. `--caddy skip` is the
 * pre-integration smoke of a tree that does not have #1863's daemon change yet: the Caddy route is
 * not exercised at all, and the report says so. Nothing here starts the Tailscale overlay: its
 * startup, its secret mount and Funnel refusal through Tailscale are not verified by this check.
 *
 * `--apparmor` adds compose.apparmor.yaml (the apparmor/orrery-server profile, which must
 * already be loaded on the host), as on a Docker host with AppArmor.
 *
 * `--rust-daemon` runs the Rust daemon that the image carries (`build-image.sh --rust-daemon`; the
 * incubating flag `rust-daemon`, #2519) and checks that it is the process that serves.
 *
 * Every container, volume and network it makes is named `orrery-hardening-<random>-…` (an
 * override file renames the compose file's fixed names) and removed at the end unless `--keep`.
 *
 * Checks, each named in the output:
 *   settings     the container runs read-only, with no capabilities, no-new-privileges, the
 *                hardened seccomp profile, limits, and no published port
 *   process      the daemon process: the image's own program, uid 10001, CapEff and CapBnd 0, NoNewPrivs 1, seccomp filter
 *   readOnly     the image's files cannot be written; /tmp can
 *   sandbox      bubblewrap makes a user and pid namespace with a new /proc in the hardened
 *                container (as `--sandbox` expects), and the daemon's advisory namespace
 *                preflight line agrees, if the image logs one
 *   defaultDeny  with Docker's default seccomp profile the same probe is refused
 *   caddy        with compose.caddy.yaml and a test CA: no credential is 401, a credential's
 *                hello and runs.list succeed, a Funnel request is 403, and the daemon container
 *                still publishes no port (with `--caddy skip`, not run, and said)
 * Exit status 0 only when every check that ran passed.
 */
import { spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { chmodSync, cpSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const { values } = parseArgs({
  options: {
    image: { type: "string" },
    sandbox: { type: "string", default: "available" },
    apparmor: { type: "boolean", default: false },
    caddy: { type: "string", default: "required" },
    "rust-daemon": { type: "boolean", default: false },
    keep: { type: "boolean", default: false },
  },
});
if (
  !values.image ||
  !["available", "unavailable", "any"].includes(values.sandbox) ||
  !["required", "skip"].includes(values.caddy)
) {
  console.error(
    "usage: node tools/docker/hardening-check.mjs --image IMAGE [--apparmor] [--sandbox available|unavailable|any] [--caddy required|skip] [--rust-daemon] [--keep]",
  );
  process.exit(2);
}
const image = values.image;
const prefix = `orrery-hardening-${randomBytes(4).toString("hex")}`;
const source = join(dirname(fileURLToPath(import.meta.url)), "../../docker/server");
const work = mkdtempSync(join(tmpdir(), "orrery-hardening-"));
const project = join(work, "server");
cpSync(source, project, { recursive: true });
const BWRAP = [
  "bwrap",
  "--unshare-user",
  "--unshare-pid",
  "--ro-bind",
  "/",
  "/",
  "--proc",
  "/proc",
  "--dev",
  "/dev",
  "/bin/true",
];
const results = [];
/** One line of the report, on stdout. */
const say = (line) => process.stdout.write(`${line}\n`);

function run(program, args, options = {}) {
  const result = spawnSync(program, args, { encoding: "utf8", maxBuffer: 64 << 20, ...options });
  return {
    status: result.status,
    out: `${result.stdout ?? ""}${result.stderr ?? ""}`.trim(),
    stdout: result.stdout ?? "",
  };
}
function must(program, args, options) {
  const result = run(program, args, options);
  if (result.status !== 0) throw new Error(`${program} ${args.join(" ")} exited ${result.status}: ${result.out}`);
  return result.stdout.trim();
}

// The compose file's fixed names (container `orrery`, volumes `orrery-*`) renamed for this run.
writeFileSync(
  join(project, "compose.check.yaml"),
  [
    "services:",
    "  orrery:",
    `    container_name: ${prefix}-orrery`,
    ...(values["rust-daemon"]
      ? ["    environment:", "      ORRERY_INCUBATING: docker-images,rust-daemon", "      ORRERY_DAEMON_IMPL: rust"]
      : []),
    "volumes:",
    ...["orrery-state", "orrery-workspaces", "orrery-home", "orrery-proxy"].flatMap((v) => [
      `  ${v}:`,
      `    name: ${prefix}-${v}`,
    ]),
    "",
  ].join("\n"),
);
const env = { ...process.env, ORRERY_IMAGE: image, ORRERY_HOSTNAME: "orrery.test" };
const composeArgs = (...files) => [
  "compose",
  "-p",
  prefix,
  ...files.flatMap((f) => ["-f", f]),
  "-f",
  "compose.check.yaml",
];
const compose = (files, ...args) => must("docker", [...composeArgs(...files), ...args], { cwd: project, env });
const container = `${prefix}-orrery`;
/** The compose files of the hardened daemon on this host. */
const base = values.apparmor ? ["compose.yaml", "compose.apparmor.yaml"] : ["compose.yaml"];

function waitHealthy(name) {
  for (let i = 0; i < 90; i++) {
    const state = run("docker", ["inspect", "-f", "{{.State.Health.Status}} {{.State.Status}}", name]).stdout.trim();
    if (state.startsWith("healthy")) return;
    if (state.endsWith("exited")) break;
    spawnSync("sleep", ["2"]);
  }
  throw new Error(`${name} did not become healthy:\n${run("docker", ["logs", name]).out.slice(-4000)}`);
}

async function check(name, fn) {
  try {
    const note = await fn();
    results.push({ name, ok: true, note });
    say(`ok    ${name}${note ? `: ${note}` : ""}`);
  } catch (error) {
    results.push({ name, ok: false });
    say(`FAIL  ${name}: ${error instanceof Error ? error.message : String(error)}`);
  }
}
function skip(name, why) {
  results.push({ name, ok: true, skipped: true });
  say(`skip  ${name}: ${why}`);
}
function expect(condition, message) {
  if (!condition) throw new Error(message);
}

try {
  compose(base, "up", "-d");
  waitHealthy(container);

  await check("settings", () => {
    const host = JSON.parse(must("docker", ["inspect", "-f", "{{json .HostConfig}}", container]));
    expect(host.ReadonlyRootfs === true, "the root file system is not read-only");
    expect(host.Privileged === false, "the container is privileged");
    expect(JSON.stringify(host.CapDrop) === '["ALL"]', `cap_drop is ${JSON.stringify(host.CapDrop)}`);
    expect(!host.CapAdd?.length, `cap_add is ${JSON.stringify(host.CapAdd)}`);
    const opts = host.SecurityOpt ?? [];
    expect(opts.includes("no-new-privileges:true") || opts.includes("no-new-privileges"), "no no-new-privileges");
    const seccomp = opts.find((o) => o.startsWith("seccomp="));
    expect(seccomp && seccomp.includes("Orrery (#1862)"), "the hardened seccomp profile is not applied");
    expect(host.PidsLimit > 0 && host.Memory > 0 && host.NanoCpus > 0, "a resource limit is missing");
    expect(
      Object.keys(host.PortBindings ?? {}).length === 0,
      `ports are published: ${JSON.stringify(host.PortBindings)}`,
    );
    expect(must("docker", ["port", container]) === "", "docker port lists a port");
  });

  await check("process", () => {
    const status = must("docker", [
      "exec",
      container,
      "sh",
      "-c",
      // Of the image's own programs only: this shell's command line has the words too.
      'for d in /proc/[0-9]*; do exe=$(readlink $d/exe); case "$exe" in /opt/orrery/*) if tr "\\0" " " < $d/cmdline | grep -q "orrery-daemon.mjs serve"; then echo "Exe: $exe"; cat $d/status; exit 0; fi;; esac; done; exit 1',
    ]);
    const field = (key) => status.match(new RegExp(`^${key}:\\s*(.*)$`, "m"))?.[1]?.trim();
    // The Rust daemon takes the place of the Node process that starts it, command line included.
    const program = values["rust-daemon"] ? "/opt/orrery/orrery-daemon" : "/opt/orrery/runtime/bin/node";
    expect(field("Exe") === program, `the daemon runs ${field("Exe")}, not ${program}`);
    expect(
      field("Uid")
        ?.split(/\s+/)
        .every((u) => u === "10001"),
      `Uid is ${field("Uid")}`,
    );
    expect(/^0+$/.test(field("CapEff") ?? ""), `CapEff is ${field("CapEff")}`);
    expect(/^0+$/.test(field("CapPrm") ?? ""), `CapPrm is ${field("CapPrm")}`);
    expect(/^0+$/.test(field("CapBnd") ?? ""), `CapBnd is ${field("CapBnd")}`);
    expect(field("NoNewPrivs") === "1", `NoNewPrivs is ${field("NoNewPrivs")}`);
    expect(field("Seccomp") === "2", `Seccomp is ${field("Seccomp")}`);
    return "uid 10001, CapEff 0, CapBnd 0, NoNewPrivs 1, seccomp filter";
  });

  await check("readOnly", () => {
    const image = run("docker", ["exec", container, "sh", "-c", "touch /opt/orrery/x"]);
    expect(
      image.status !== 0 && /Read-only file system/.test(image.out),
      `writing the image did not fail as read-only: ${image.out}`,
    );
    must("docker", ["exec", container, "sh", "-c", "touch /tmp/x && rm /tmp/x"]);
  });

  await check("sandbox", () => {
    const probe = run("docker", ["exec", container, ...BWRAP]);
    // The daemon's advisory preflight: on stdout when it passed, as a stderr warning when not.
    const logged = run("docker", ["logs", container]).out.match(/agent namespace preflight: (passed|failed)\b.*$/m);
    const made = probe.status === 0;
    const note = `bwrap ${made ? "made the namespaces" : `refused (${probe.out})`}; daemon: ${logged?.[0] ?? "no namespace preflight line (image without #1862's preflight)"}`;
    if (values.sandbox === "available") expect(made, note);
    if (values.sandbox === "unavailable") expect(!made, note);
    if (logged) expect(logged[1] === (made ? "passed" : "failed"), `the preflight disagrees: ${note}`);
    return note;
  });

  await check("defaultDeny", () => {
    const probe = run("docker", [
      "run",
      "--rm",
      "--name",
      `${prefix}-default`,
      "--user",
      "10001:10001",
      "--read-only",
      "--cap-drop",
      "ALL",
      "--security-opt",
      "no-new-privileges:true",
      "--entrypoint",
      BWRAP[0],
      image,
      ...BWRAP.slice(1),
    ]);
    expect(probe.status !== 0, "bwrap made a user namespace under Docker's default profile");
    expect(!/not found|no such file/i.test(probe.out), `bwrap did not run: ${probe.out}`);
    return probe.out.split("\n").at(-1);
  });

  // With the flag compose.yaml sets: help leaves an incubating option out without it (#2349).
  const help = run("docker", [
    "run",
    "--rm",
    "--env",
    "ORRERY_INCUBATING=docker-images",
    "--entrypoint",
    "/usr/local/bin/orrery",
    image,
    "serve",
    "--help",
  ]).out;
  if (values.caddy === "skip") {
    skip("caddy", "pre-integration smoke: the Caddy sidecar route is not exercised (--caddy skip)");
  } else {
    await check("caddy", () => {
      expect(
        help.includes("--proxy-socket"),
        "this image's orrery serve has no --proxy-socket: #1863's daemon change is not in this tree",
      );
      const certs = join(project, "caddy", "certs");
      mkdirSync(certs, { recursive: true });
      const ssl = (...args) => must("openssl", args, { cwd: work });
      ssl(
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-days",
        "1",
        "-subj",
        "/CN=Orrery hardening test CA",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
      );
      ssl(
        "req",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-subj",
        "/CN=orrery.test",
        "-keyout",
        join(certs, "key.pem"),
        "-out",
        "server.csr",
      );
      writeFileSync(join(work, "ext"), "subjectAltName=DNS:orrery.test\n");
      ssl(
        "x509",
        "-req",
        "-in",
        "server.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-days",
        "1",
        "-extfile",
        "ext",
        "-out",
        join(certs, "cert.pem"),
      );
      chmodSync(join(certs, "key.pem"), 0o644);
      // A free host port for 443, instead of the example's own 443.
      writeFileSync(
        join(project, "compose.check-port.yaml"),
        'services:\n  caddy:\n    ports: !override\n      - "127.0.0.1:18443:443"\n',
      );
      compose([...base, "compose.caddy.yaml", "compose.check-port.yaml"], "up", "-d", "--wait");
      expect(must("docker", ["port", container]) === "", "the daemon container publishes a port");
      const token = must("docker", [
        "exec",
        container,
        "orrery",
        "auth",
        "issue",
        "hardening-check",
        "--preset",
        "client",
        "--json",
      ]);
      const bearer = JSON.parse(token).token;
      const rpc = (method, params, headers = []) =>
        run("curl", [
          "-sS",
          "--noproxy",
          "*",
          "--cacert",
          join(work, "ca.pem"),
          "--resolve",
          "orrery.test:18443:127.0.0.1",
          "-w",
          "\n%{http_code}",
          ...headers.flatMap((h) => ["-H", h]),
          "-X",
          "POST",
          "--data-binary",
          JSON.stringify({ kind: "request", id: 1, method, params }),
          "https://orrery.test:18443/rpc",
        ]);
      const code = (r) => r.stdout.trim().split("\n").at(-1);
      const hello = { client: "hardening-check", protocol: { major: 2, minor: 0 } };
      const anonymous = rpc("hello", hello);
      expect(code(anonymous) === "401", `no credential answered ${code(anonymous)}`);
      const auth = `Authorization: Bearer ${bearer}`;
      const greeted = rpc("hello", hello, [auth]);
      expect(
        code(greeted) === "200" && /"ok":true/.test(greeted.stdout),
        `hello answered ${greeted.out.slice(0, 300)}`,
      );
      const runs = rpc("runs.list", {}, [auth]);
      expect(code(runs) === "200" && /"runs":\[/.test(runs.stdout), `runs.list answered ${runs.out.slice(0, 300)}`);
      const funnel = rpc("hello", hello, [auth, "Tailscale-Funnel-Request: ?1"]);
      expect(code(funnel) === "403", `a Funnel request answered ${code(funnel)}`);
      return "401 without a credential, hello and runs.list with one, 403 for Funnel, no daemon port";
    });
  }
} catch (error) {
  results.push({ name: "setup", ok: false });
  say(`FAIL  setup: ${error instanceof Error ? error.message : String(error)}`);
} finally {
  if (values.keep) {
    say(`kept: compose project ${prefix} in ${project}`);
  } else {
    run("docker", [...composeArgs(...base, "compose.caddy.yaml"), "down", "-v", "--remove-orphans"], {
      cwd: project,
      env,
    });
    rmSync(work, { recursive: true, force: true });
  }
}
const failed = results.filter((r) => !r.ok);
say(`${results.length - failed.length} of ${results.length} checks passed`);
process.exit(failed.length ? 1 : 0);
