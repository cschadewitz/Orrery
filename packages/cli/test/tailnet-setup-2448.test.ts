/**
 * Setting up a server over a real tailnet, end to end (#2448): `orrery remote add --tailnet
 * --push-bundle` from one machine to another that has systemd, Tailscale SSH and no Orrery, then
 * joining it to a pool, pushing the repository, copying a workflow, restarting its daemon to load
 * them, and delegating a step to it (packages/testing/src/tailnet-machines.ts).
 *
 * The command line and the setup scripts are this checkout's. What they install is `BASELINE`, a
 * published release's signed server bundle, whose signature the server checks as always. It is
 * pinned rather than the checkout's own version, which has no published bundle while a release is
 * being prepared. A candidate's own signed bundle is accepted separately (docs/RELEASING.md).
 * The machines have no internet, so this process downloads what the client would and the client's
 * `fetch` answers from that; its own checks of it all still run.
 *
 * Runs only where `ORRERY_TAILNET_MACHINES=1` (the Tailnet workflow). Needs `pnpm run build`.
 * The cases are one flow and run in order.
 */
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { httpsFetch, prepareCourier, type CourierFetch } from "@orrery/protocol/server-courier";
import { repoRoot } from "@orrery/testing/child-bundle";
import { startTailnet, type Tailnet } from "@orrery/testing/tailnet-machines";
import { MACHINE_WORKSPACE, type ExecResult, type Machine } from "@orrery/testing/two-machines";

/** The release the server installs, and its bundle manifest's digest (which names the archive's). */
const BASELINE = {
  version: "0.10.0",
  manifest: "a5922430f27ee1f11ef98cdb657909e2d6f15bf8f165fe9fadb7b65e25ba6b62",
};
const ROOT = "/home/orrery/.local/share/orrery-server";
const RESPONSES = "/home/orrery/responses";
/** Where the bundled command line looks for a checkout's setup scripts. */
const SCRIPTS = "/tools/deploy";
const SETUP = ["orrery-server-setup.py", "orrery-release.py"];

/** Preloaded into the client's `orrery`: `fetch` for https answers only from `RESPONSES`. */
const PRELOAD = `
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
const real = globalThis.fetch;
globalThis.fetch = async (input, init) => {
  const url = String(input?.url ?? input);
  if (!url.startsWith("https://")) return real(input, init);
  const response = new Response(readFileSync("${RESPONSES}/" + createHash("sha256").update(url).digest("hex")));
  Object.defineProperty(response, "url", { value: url });
  return response;
};
`;

/** The public release record, read signed in: a shared runner's anonymous reads run out. */
async function releaseRecord(url: string, token: string): Promise<Buffer> {
  const response = await fetch(url, {
    headers: { accept: "application/vnd.github+json", authorization: `Bearer ${token}` },
  });
  if (!response.ok) throw new Error(`${url}: ${response.status}`);
  return Buffer.from(await response.arrayBuffer());
}

const REMOTE_TASK = `
id: remote-task
name: remote-task
start: s
nodes:
  s: { type: start }
  done: { type: end }
edges:
  - { from: s, to: done }
`;

const DELEGATE = `
id: delegate
name: delegate
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: { id: pooled }, prompt: "Go" }
  done: { type: end }
edges:
  - { from: s, to: work }
  - { from: work, to: done }
`;

const config = (agents: string) => `version: 1
experimental: { tailnet-hosts: true }
workflows: [workflows/*.yaml]
templates: []
${agents}
`;

describe("setting up a server over a real tailnet (#2448)", () => {
  let tailnet: Tailnet | undefined;
  let laptop: Machine;
  let server: Machine;

  const sh = (machine: Machine, script: string, timeoutMs = 60_000) =>
    machine.exec(["sh", "-c", script], { timeoutMs });
  const ok = (out: ExecResult) => {
    expect(out, `${out.stdout}\n${out.stderr}`).toMatchObject({ status: 0 });
    return out.stdout + out.stderr;
  };
  const orrery = (args: string) =>
    sh(
      laptop,
      `cd ${MACHINE_WORKSPACE} && NODE_OPTIONS="--import=/home/orrery/preload.mjs" orrery ${args}`,
      5 * 60_000,
    );
  const add = (more = "") => orrery(`remote add orrery@server --tailnet --push-bundle ${more}`);
  const daemonPid = async () =>
    ok(
      await sh(server, "XDG_RUNTIME_DIR=/run/user/$(id -u) systemctl --user show orrery.service -p MainPID --value"),
    ).trim();

  beforeAll(async () => {
    tailnet = await startTailnet(["laptop", "server"], { ssh: ["server"], servers: ["server"] });
    if (!tailnet) return;
    laptop = tailnet.machines.laptop!;
    server = tailnet.machines.server!;
    await tailnet.nodeId(laptop, "server");
    // What the client is about to download, by its own code: answers kept by address.
    const cache = await mkdtemp(join(tmpdir(), "orrery-courier-"));
    try {
      const token = process.env.GITHUB_TOKEN;
      const answers = new Map<string, Buffer>();
      const keep: CourierFetch = async (url, limit, accept) => {
        const answer = await (token && url.startsWith("https://api.github.com/")
          ? releaseRecord(url, token)
          : httpsFetch(url, limit, accept));
        answers.set(url, answer);
        return answer;
      };
      await prepareCourier({ version: BASELINE.version, cacheDir: cache, fetch: keep });
      const digests = [...answers.values()].map((answer) => createHash("sha256").update(answer).digest("hex"));
      expect(digests, `the published ${BASELINE.version} bundle manifest changed`).toContain(BASELINE.manifest);
      for (const [url, answer] of answers)
        await laptop.writeFile(`${RESPONSES}/${createHash("sha256").update(url).digest("hex")}`, answer);
    } finally {
      await rm(cache, { recursive: true, force: true });
    }
    await laptop.exec(["install", "-d", "-o", "orrery", SCRIPTS], { user: "root" });
    for (const file of SETUP)
      await laptop.writeFile(`${SCRIPTS}/${file}`, await readFile(join(repoRoot, "tools", "deploy", file)));
    await laptop.writeFile("/home/orrery/preload.mjs", PRELOAD);
    // A command line installs its own version: this checkout's says it is the baseline.
    const program = "/opt/orrery-server/orrery-daemon.mjs";
    const own = /(function readOrreryVersion\(\) \{\s*return true \? )"[^"]+"/g;
    const source = ok(await laptop.exec(["cat", program]));
    expect(source.match(own)).toHaveLength(1);
    ok(
      await laptop.exec(["sh", "-c", `cat > ${program}`], {
        user: "root",
        input: source.replace(own, `$1"${BASELINE.version}"`),
      }),
    );
    expect(ok(await laptop.exec(["orrery", "--version"])).trim()).toBe(BASELINE.version);
    await laptop.writeFile(`${MACHINE_WORKSPACE}/orrery.config.yaml`, config("agents: []"));
    await laptop.writeFile(`${MACHINE_WORKSPACE}/workflows/remote-task.yaml`, REMOTE_TASK);
    ok(
      await sh(
        laptop,
        `cd ${MACHINE_WORKSPACE} && git init -qb main && git config user.name t && git config user.email t@example.com && git add -A && git commit -qm start`,
      ),
    );
  }, 900_000);

  afterAll(async () => {
    await tailnet?.close();
  }, 60_000);

  it("installs the signed server once the person confirmed what it showed", async (ctx) => {
    if (!tailnet) return ctx.skip();
    expect((await server.exec(["pgrep", "-x", "sshd"])).status).not.toBe(0);
    const shown = await add();
    const text = shown.stdout + shown.stderr;
    expect(text).toContain(`${server.hostKeyFingerprint} (advertised by your tailnet's coordination server)`);
    // Read only until then.
    expect((await server.exec(["test", "-e", ROOT])).status).not.toBe(0);
    const code = /--confirm (\S+)/.exec(text)?.[1];
    expect(code, text).toBeDefined();
    ok(await add(`--confirm ${code}`));
    expect(await daemonPid()).toMatch(/^[1-9]\d*$/);
  }, 600_000);

  it("joins it to a pool, with this repository and workflow", async (ctx) => {
    if (!tailnet) return ctx.skip();
    const join = "--join --pool builders --repo . --workflow remote-task";
    const waiting = await add(join);
    // Set up already, so nothing is asked again; it waits for an agent that delegates to the pool.
    expect(waiting.status, waiting.stdout + waiting.stderr).toBe(4);
    const path = `${MACHINE_WORKSPACE}/orrery.config.yaml`;
    const written = ok(await laptop.exec(["cat", path]));
    expect(written).toContain("builders");
    const agent =
      "agents:\n  - { id: pooled, type: orrery-daemon, pool: builders, workflow: remote-task, sessionMode: per-step }";
    expect(written).toMatch(/^agents: \[\]$/m);
    await laptop.writeFile(path, written.replace(/^agents: \[\]$/m, agent));
    await laptop.writeFile(`${MACHINE_WORKSPACE}/workflows/delegate.yaml`, DELEGATE);
    // The repository it works in now is a setting its daemon reads when it starts.
    expect(ok(await add(join))).toContain("its daemon uses it after a restart");
  }, 600_000);

  it("restarts its daemon on the same release, which then takes a delegated step", async (ctx) => {
    if (!tailnet) return ctx.skip();
    const before = await daemonPid();
    const ssh = "ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null orrery@server";
    const restart = (root: string) =>
      sh(laptop, `${ssh} python3 - --restart --root ${root} < ${SCRIPTS}/${SETUP[0]}`, 120_000);
    // Another whole server directory, which this account's service does not run: nothing is restarted.
    const stale = "/home/orrery/older-server";
    ok(await sh(server, `cp -a ${ROOT} ${stale} && ln -sfn ${stale}/releases/v${BASELINE.version} ${stale}/current`));
    const refused = await restart(stale);
    expect(refused.status, refused.stdout + refused.stderr).toBe(2);
    expect(refused.stdout).toContain(`does not run the daemon in ${stale}`);
    expect(await daemonPid()).toBe(before);

    const out = ok(await restart(ROOT));
    expect(out).toContain('"restarted": true');
    expect(out).toContain(`"version": "${BASELINE.version}"`);
    expect(await daemonPid()).not.toBe(before);
    expect(ok(await orrery("run delegate"))).toContain("completed: success");
  }, 300_000);
});
