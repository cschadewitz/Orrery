/**
 * The two-machine fixture (./two-machines.ts) on a real tailnet, for the `tailnet-hosts` feature
 * (#1225): the same containers, each running the official Tailscale client, joined to a tailnet
 * of their own whose control plane is a Headscale container. Nothing here is a stand-in for
 * Tailscale: discovery, advertised host keys, Tailscale SSH and its check mode are the client's
 * own. It needs no account, no auth key from anyone and no internet once the images are pulled.
 *
 * What it does not cover: Tailscale's own coordination server and its default policy, and MagicDNS
 * outside a container. Those need a tailnet of the person's own.
 *
 * It runs only where `ORRERY_TAILNET_MACHINES=1` (the Tailnet workflow sets it). The machines need
 * `/dev/net/tun` and NET_ADMIN. `ORRERY_TAILSCALE_IMAGE` names another Tailscale image, to run the
 * same cases on another release.
 */
import { copyFile, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { repoRoot } from "./child-bundle.js";
import { MACHINE_USER, machineImage, must, run, startContainers, type Machine, type Machines } from "./two-machines.js";

/** Set to `1` to run the machines; without it `startTailnet` answers `undefined`. */
export const TAILNET_MACHINES_ENV = "ORRERY_TAILNET_MACHINES";

/** A base image that already has the server machine's packages, for a build host with no Ubuntu archive. */
const SERVER_BASE_ENV = "ORRERY_SERVER_MACHINE_BASE";

/** tailscale/tailscale:v1.104.7 */
const TAILSCALE_IMAGE = "tailscale/tailscale@sha256:72c1e19e0aedca96b8533bbb0b4368564410ff20b17e53b804eb6c1f04a31be4";
/** headscale/headscale:0.29.9 */
const HEADSCALE_IMAGE = "headscale/headscale@sha256:283bc78297214ae91da36c90ac0ee71c81a98afc2d47e0f4bd1eecde049ae1c8";

/** The control plane's name on the machines' network, and its https origin (check-mode pages are there). */
const CONTROL = "control";
const CONTROL_ORIGIN = `https://${CONTROL}`;

/** Whether the tailnet's one ssh rule lets a login in, or asks for approval first (check mode). */
export type SshPolicy = "accept" | "check";

export interface Tailnet {
  readonly machines: Machines["machines"];
  /** A machine's stable node ID, as the client on `from` reports it. */
  nodeId(from: Machine, name: string): Promise<string>;
  /** Take a machine off the tailnet, and put it back. */
  down(machine: Machine): Promise<void>;
  up(machine: Machine): Promise<void>;
  rename(nodeId: string, name: string): Promise<void>;
  /** Remove the machine from the tailnet and join it again under its own name: a different node. */
  rejoin(machine: Machine, nodeId: string): Promise<void>;
  /** Give the machine new SSH host keys, as a reinstall does; it stays the same node. */
  replaceHostKeys(machine: Machine): Promise<void>;
  setSshPolicy(action: SshPolicy): Promise<void>;
  /** Approve a login waiting in check mode, by the link its banner showed. */
  approve(url: string): Promise<void>;
  close(): Promise<void>;
}

const policy = (action: SshPolicy) =>
  JSON.stringify({
    acls: [{ action: "accept", src: ["*"], dst: ["*:*"] }],
    ssh: [
      {
        action,
        ...(action === "check" ? { checkPeriod: "1h" } : {}),
        src: ["owner@"],
        dst: ["autogroup:self"],
        users: [MACHINE_USER],
      },
    ],
  });

/** Its own relay (DERP) and no public one, so the tailnet works on a network with no way out. */
const HEADSCALE_CONFIG = JSON.stringify({
  server_url: CONTROL_ORIGIN,
  listen_addr: "0.0.0.0:443",
  tls_cert_path: "/etc/headscale/tls.crt",
  tls_key_path: "/etc/headscale/tls.key",
  noise: { private_key_path: "/var/lib/headscale/noise.key" },
  prefixes: { v4: "100.64.0.0/10", v6: "fd7a:115c:a1e0::/48" },
  derp: {
    server: {
      enabled: true,
      region_id: 999,
      region_code: "test",
      region_name: "test",
      stun_listen_addr: "0.0.0.0:3478",
      private_key_path: "/var/lib/headscale/derp.key",
      automatically_add_embedded_derp_region: true,
    },
    urls: [],
  },
  database: { type: "sqlite", sqlite: { path: "/var/lib/headscale/db.sqlite" } },
  dns: { magic_dns: true, base_domain: "tailnet.test", override_local_dns: false, nameservers: { global: [] } },
  policy: { mode: "file", path: "/etc/headscale/policy.json" },
  disable_check_updates: true,
});

/**
 * Start one machine per name and join each to the tailnet. The ones in `ssh` run Tailscale SSH
 * and no sshd, so a login to them can only be Tailscale's. The ones in `servers` have no Orrery and
 * run systemd, with the Tailscale client as its service: machines for `orrery remote add` to set up.
 */
export async function startTailnet(
  names: readonly string[],
  options: {
    ssh: readonly string[];
    servers?: readonly string[];
    /** More of the machines' environment. Every process has it but a login over ssh, as on a real host. */
    env?: Readonly<Record<string, string>>;
  },
): Promise<Tailnet | undefined> {
  if (process.env[TAILNET_MACHINES_ENV] !== "1") return undefined;
  const work = await mkdtemp(join(tmpdir(), "orrery-tailnet-"));
  let control: string | undefined;
  let fixture: Awaited<ReturnType<typeof startContainers>> | undefined;
  const close = async () => {
    if (control) await run("docker", ["rm", "-f", control]);
    await fixture?.close();
    await rm(work, { recursive: true, force: true });
  };
  try {
    fixture = await startContainers(names, {
      image: tailnetImage,
      runArgs: [
        ...["--cap-add", "NET_ADMIN", "--device", "/dev/net/tun"],
        // As anyone with their own control plane sets it, for the daemon and the command line.
        ...["-e", `ORRERY_TAILNET_LOGIN_ORIGIN=${CONTROL_ORIGIN}`],
        ...Object.entries(options.env ?? {}).flatMap(([name, value]) => ["-e", `${name}=${value}`]),
      ],
      servers: {
        names: options.servers ?? [],
        image: serverImage,
        // What systemd needs to run as a container's first process.
        runArgs: ["--privileged", "--cgroupns=private", "--tmpfs", "/run", "--tmpfs", "/tmp"],
      },
    });
    const { machines, network } = fixture;
    const etc = join(work, "headscale");
    const authority = await writeControlFiles(etc);
    const container = network.replace("machines", CONTROL);
    control = container;
    await must("docker", [
      "create",
      ...["--name", container, "--hostname", CONTROL, "--network", network, "--network-alias", CONTROL],
      ...["--tmpfs", "/var/lib/headscale", HEADSCALE_IMAGE, "serve"],
    ]);
    await must("docker", ["cp", "-q", etc, `${container}:/etc/`]);
    await must("docker", ["start", container]);
    const headscale = (...args: string[]) => must("docker", ["exec", container, "headscale", ...args]);
    await eventually("the control plane", () => headscale("users", "create", "owner"));
    const key = (
      JSON.parse(await headscale("preauthkeys", "create", "-u", "1", "--reusable", "-o", "json")) as { key: string }
    ).key;

    const root = async (machine: Machine, script: string, input?: string) => {
      const out = await machine.exec(["sh", "-c", script], {
        user: "root",
        ...(input !== undefined ? { input } : {}),
      });
      if (out.status !== 0) throw new Error(`${machine.name}: ${script} failed (${out.status}): ${out.stderr}`);
      return out.stdout;
    };
    // As a service where there is systemd, since a login's session depends on it.
    const startClient = (machine: Machine) =>
      root(
        machine,
        options.servers?.includes(machine.name)
          ? "systemctl start tailscaled"
          : "mkdir -p /run/tailscale && (nohup tailscaled > /var/log/tailscaled.log 2>&1 &)",
      );
    const up = async (machine: Machine) => {
      const ssh = options.ssh.includes(machine.name) ? "--ssh" : "";
      await eventually(`${machine.name} to join the tailnet`, () =>
        root(machine, `tailscale up --timeout 20s --login-server ${CONTROL_ORIGIN} --auth-key ${key} ${ssh}`),
      );
    };
    await Promise.all(
      Object.values(machines).map(async (machine) => {
        await root(
          machine,
          "cat > /usr/local/share/ca-certificates/tailnet-test.crt && update-ca-certificates >/dev/null 2>&1",
          authority,
        );
        if (options.ssh.includes(machine.name)) await root(machine, "pkill -x sshd");
        await startClient(machine);
        await up(machine);
      }),
    );
    return {
      machines,
      // A machine that just joined takes a moment to reach the others.
      nodeId: (from, name) =>
        eventually(`${name} on ${from.name}'s tailnet`, async () => {
          const status = JSON.parse(await root(from, "tailscale status --json")) as {
            Peer?: Record<string, { ID: string; HostName: string; Online: boolean }>;
          };
          const peer = Object.values(status.Peer ?? {}).find((p) => p.HostName === name && p.Online);
          if (!peer) throw new Error("it is not listed as online");
          return peer.ID;
        }),
      down: async (machine) => void (await root(machine, "tailscale down")),
      up,
      rename: async (nodeId, name) => void (await headscale("nodes", "rename", "-i", nodeId, name)),
      rejoin: async (machine, nodeId) => {
        await root(machine, "pkill -x tailscaled; while pgrep -x tailscaled >/dev/null; do sleep 0.1; done");
        await headscale("nodes", "delete", "-i", nodeId, "--force");
        await root(machine, "rm -rf /var/lib/tailscale");
        await startClient(machine);
        await up(machine);
      },
      replaceHostKeys: async (machine) => {
        await root(
          machine,
          "pkill -x tailscaled; while pgrep -x tailscaled >/dev/null; do sleep 0.1; done; rm -f /etc/ssh/ssh_host_* && ssh-keygen -A >/dev/null",
        );
        await startClient(machine);
        await up(machine);
      },
      setSshPolicy: async (action) => {
        await writeFile(join(etc, "policy.json"), policy(action));
        await must("docker", ["cp", "-q", join(etc, "policy.json"), `${container}:/etc/headscale/policy.json`]);
        await must("docker", ["kill", "-s", "HUP", container]);
        // The control plane reloads it and sends it to the machines, which apply it as it arrives.
        await delay(3_000);
      },
      approve: async (url) => void (await headscale("auth", "approve", "--auth-id", url.split("/").at(-1)!)),
      close,
    };
  } catch (error) {
    await close();
    throw error;
  }
}

/** The control plane's files, with a certificate from an authority made here. Answers the authority's. */
async function writeControlFiles(dir: string): Promise<string> {
  await mkdir(dir);
  await writeFile(join(dir, "config.yaml"), HEADSCALE_CONFIG);
  await writeFile(join(dir, "policy.json"), policy("accept"));
  const crt = join(dir, "tls.crt");
  // Self-signed, and its own authority: the machines trust exactly this certificate.
  await must("openssl", [
    ...["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", `/CN=${CONTROL}`],
    ...["-addext", `subjectAltName=DNS:${CONTROL}`, "-keyout", join(dir, "tls.key"), "-out", crt],
  ]);
  // Read by the image's own unprivileged user; this key lives as long as the test.
  await must("chmod", ["-R", "a+rX", dir]);
  return must("cat", [crt]);
}

let tailnetBuild: Promise<string> | undefined;
const tailnetImage = () => (tailnetBuild ??= buildTailnetImage());

/** The machine a server setup starts from: systemd, the Tailscale client, and no Orrery. */
async function serverImage(): Promise<string> {
  const base = await tailnetImage();
  const context = await mkdtemp(join(tmpdir(), "orrery-server-image-"));
  try {
    await copyFile(
      join(repoRoot, "packages", "testing", "machine", "tailnet-server.Dockerfile"),
      join(context, "Dockerfile"),
    );
    const tag = `${base}-server`;
    const given = process.env[SERVER_BASE_ENV];
    await must(
      "docker",
      [
        ...["build", "-q", "--build-arg", `MACHINE=${base}`],
        ...(given ? ["--build-arg", `BASE=${given}`] : []),
        ...["-t", tag, context],
      ],
      { timeoutMs: 600_000 },
    );
    return tag;
  } finally {
    await rm(context, { recursive: true, force: true });
  }
}

async function buildTailnetImage(): Promise<string> {
  const machine = await machineImage();
  const tailscale = process.env.ORRERY_TAILSCALE_IMAGE || TAILSCALE_IMAGE;
  const context = await mkdtemp(join(tmpdir(), "orrery-tailnet-image-"));
  try {
    await copyFile(join(repoRoot, "packages", "testing", "machine", "tailnet.Dockerfile"), join(context, "Dockerfile"));
    const tag = `${machine}-tailnet`;
    await must(
      "docker",
      [
        ...["build", "-q", "--build-arg", `MACHINE=${machine}`, "--build-arg", `TAILSCALE=${tailscale}`],
        ...["-t", tag, context],
      ],
      { timeoutMs: 300_000 },
    );
    return tag;
  } finally {
    await rm(context, { recursive: true, force: true });
  }
}

async function eventually<T>(what: string, attempt: () => Promise<T>, tries = 15): Promise<T> {
  for (let left = tries; ; left--) {
    try {
      return await attempt();
    } catch (error) {
      if (left <= 1) throw new Error(`gave up waiting for ${what}: ${(error as Error).message}`, { cause: error });
      await delay(1_000);
    }
  }
}
