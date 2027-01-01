/**
 * A step delegated to another daemon takes part in its collaboration group, with a real `orrery serve`
 * at both ends (#376; experimental flag `peer-collaboration`). peers-bridge-two-daemons-376 holds the
 * bridge itself to what it promises, with a parent composed in the test; this one shows that `serve`
 * gives its delegated steps its own peer service, which only a real-model run did (#1856).
 *
 * The parent's workflow runs two branches in one group: `lead`, a scripted agent of its own, and
 * `delegate`, whose agent is `type: orrery-daemon`, enrolled over a loopback sshd. The remote's agent
 * takes the lead's question over the bridge and answers it.
 *
 * Needs `pnpm run build` and `/usr/sbin/sshd`: skipped without sshd, unless `ORRERY_REQUIRE_SSHD=1`.
 */
import { spawnSync } from "node:child_process";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir, userInfo } from "node:os";
import { join } from "node:path";
import { afterAll, expect, it } from "vitest";
import { repoRoot } from "@orrery/testing/child-bundle";
import {
  CLI_ENTRY,
  loopbackSshd,
  startTestDaemon,
  type LoopbackSshd,
  type TestDaemon,
} from "@orrery/testing/two-daemons";

const SCRIPTED = join(repoRoot, "packages", "testing", "dist", "scripted-agent", "main.js");
const FLAG = { ORRERY_EXPERIMENTAL: "peer-collaboration" };
const JOINS = "collaboration: { group: team, can: [discover, send, receive] }";
const WAIT = { tool: "inbox_wait", arguments: { timeout_ms: 60_000 }, stopOnError: true };
const READ = { tool: "inbox_read", stopOnError: true };
const ACK = { tool: "inbox_ack", arguments: { message_ids: "{received}", receipt: "{receipt}" }, stopOnError: true };

interface Call {
  tool: string;
  isError?: boolean;
  json?: { messages?: { body: string; from: { label: string } }[] };
}

const closing: (() => Promise<void>)[] = [];
afterAll(async () => {
  for (const close of closing.reverse()) await close();
});

/** A scripted agent that makes `calls` of its peer tools in its first turn, and logs each. */
const scripted = (id: string, log: string, calls: object[]) => ({
  id,
  command: process.execPath,
  args: [SCRIPTED, "--log", log],
  env: { ORRERY_PLAYBOOK_JSON: JSON.stringify({ mcpOverAcp: true, mcpTrace: "full", turnCalls: [calls] }) },
  permissions: { default: "allow" },
});

/** One agent step between a start and an end. */
const steps = (id: string, agent: string, prompt: string) =>
  `start: s
nodes:
  s: { type: start }
  ${id}:
    type: agent
    agent: { id: ${agent} }
    prompt: ${JSON.stringify(prompt)}
    ${JOINS}
  e: { type: end }
edges: [{ from: s, to: ${id} }, { from: ${id}, to: e }]
`;

async function calls(log: string): Promise<Call[]> {
  const lines = (await readFile(log, "utf8")).split("\n").filter(Boolean);
  return lines.flatMap((line) => (JSON.parse(line) as { mcpCall?: Call }).mcpCall ?? []);
}

/** The messages an agent read, as `<label>: <body>`. */
const read = (made: Call[]) =>
  made.flatMap((call) => (call.json?.messages ?? []).map((message) => `${message.from.label}: ${message.body}`));

function cli(daemon: TestDaemon, args: string[]): string {
  const out = spawnSync(process.execPath, [CLI_ENTRY, ...args], {
    cwd: daemon.dir,
    encoding: "utf8",
    env: { PATH: process.env.PATH ?? "", HOME: join(daemon.dir, "..", "home"), ...FLAG },
  });
  if (out.status !== 0) throw new Error(`orrery ${args.join(" ")}: ${out.stderr}`);
  return out.stdout;
}

async function result<T>(daemon: TestDaemon, method: string, params: unknown): Promise<T> {
  const answer = await daemon.call(method, params);
  if (!answer.ok) throw new Error(`${method}: ${JSON.stringify(answer.error)}`);
  return answer.result as T;
}

/** The two daemons, the parent enrolled with the remote as `box`. */
async function daemons(sshd: LoopbackSshd, root: string, leadLog: string, workerLog: string) {
  const collaboration = { groups: { team: { maxParticipants: 4 } } };
  const start = async (name: string, workflow: string, more: object) => {
    const workflows = join(root, name);
    await mkdir(workflows);
    await writeFile(join(workflows, "workflow.yaml"), workflow);
    const daemon = await startTestDaemon({
      name,
      env: FLAG,
      config: JSON.stringify({
        version: 1,
        workflows: [join(workflows, "*.yaml")],
        templates: [],
        collaboration,
        ...more,
      }),
    });
    closing.push(() => daemon.close());
    return daemon;
  };
  const remote = await start(
    "peers-serve-remote",
    `id: worker-task\nname: worker task\n${steps("worker", "worker", "{{ vars.prompt }}")}`,
    {
      agents: [
        scripted("worker", workerLog, [
          WAIT,
          READ,
          ACK,
          { tool: "peers_list", untilPeer: "lead", stopOnError: true },
          { tool: "peer_send", arguments: { to: ["{peer:lead}"], body: "the parser test" }, stopOnError: true },
        ]),
      ],
    },
  );
  const branch = (id: string, agent: string, prompt: string) =>
    `      ${id}:\n        graph:\n${steps(id, agent, prompt).replace(/^(?=.)/gm, "          ")}`;
  const parent = await start(
    "peers-serve-parent",
    `id: team
name: team
start: s
nodes:
  s: { type: start }
  both:
    type: parallel
    concurrency: 2
    branches:
${branch("lead", "lead", "Find out which test fails.")}${branch("delegate", "remote", "Answer the lead.")}  e: { type: end }
edges: [{ from: s, to: both }, { from: both, to: e }]
`,
    {
      remotes: [
        {
          id: "box",
          destination: `${userInfo().username}@127.0.0.1`,
          sshPort: sshd.port,
          identityFile: sshd.identity,
          remotePort: remote.port,
        },
      ],
      agents: [
        scripted("lead", leadLog, [
          { tool: "peers_list", untilPeer: "worker", stopOnError: true },
          { tool: "peer_send", arguments: { to: ["{peer:worker}"], body: "which test fails?" }, stopOnError: true },
          WAIT,
          READ,
          ACK,
        ]),
        { id: "remote", type: "orrery-daemon", profile: "box", workflow: "worker-task" },
      ],
    },
  );
  const issued = cli(remote, ["auth", "issue", "parent-376", "--preset", "client", "--peers", "--json"]);
  await mkdir(join(parent.dir, "auth", "remotes"), { recursive: true });
  const token = `${(JSON.parse(issued) as { token: string }).token}\n`;
  await writeFile(join(parent.dir, "auth", "remotes", "box.token"), token, { mode: 0o600 });
  cli(parent, ["remote", "enroll", "box", "--json", "--host-key", sshd.hostKeyFingerprint]);
  return { parent, remote };
}

it("a delegated step of `orrery serve` takes a question from its group and answers it", async ({ skip }) => {
  const sshd = await loopbackSshd();
  if (!sshd) return skip("no /usr/sbin/sshd");
  closing.push(() => sshd.close());
  const root = await mkdtemp(join(tmpdir(), "orrery-376-serve-"));
  closing.push(() => rm(root, { recursive: true, force: true }));
  const [leadLog, workerLog] = [join(root, "lead.jsonl"), join(root, "worker.jsonl")];
  const { parent, remote } = await daemons(sshd, root, leadLog, workerLog);

  const { runId } = await result<{ runId: string }>(parent, "runs.start", { workflowId: "team" });
  interface Run {
    status: string;
    error?: { code: string; message: string };
  }
  const ended = async () => {
    const { run } = await result<{ run: Run }>(parent, "runs.get", { runId });
    return ["succeeded", "failed", "cancelled"].includes(run.status) ? run : undefined;
  };
  let run: Run | undefined;
  for (const deadline = Date.now() + 120_000; !run && Date.now() < deadline;) {
    run = await ended();
    if (!run) await new Promise((resolve) => setTimeout(resolve, 200));
  }
  expect(run, parent.output).toMatchObject({ status: "succeeded" });

  // Each read the other's words once, under the label of the step they came from.
  expect(read(await calls(workerLog))).toEqual(["lead: which test fails?"]);
  expect(read(await calls(leadLog))).toEqual(["worker: the parser test"]);
  // Each end holds the question and the answer. What its own agent read is acknowledged; what the bridge
  // took for the other end is received.
  const { runs } = await result<{ runs: { id: string }[] }>(remote, "runs.list", {});
  expect(runs).toHaveLength(1);
  const states = async (daemon: TestDaemon, id: string) => {
    type Page = { messages: { deliveries: { state: string }[] }[] };
    const { messages } = await result<Page>(daemon, "peers.messages.list", { runId: id });
    return messages.flatMap((message) => message.deliveries.map((delivery) => delivery.state));
  };
  expect(await states(parent, runId)).toEqual(["received", "acknowledged"]);
  expect(await states(remote, runs[0]!.id)).toEqual(["acknowledged", "received"]);
}, 240_000);
