/**
 * Agents on other machines over SSH, in whole programs: over ACP and through the Claude Agent SDK, with their
 * files, secrets, servers and checkouts there; cancelled, and with either end of the connection, the agent or
 * the daemon killed. What is left on the host afterwards is compared too.
 */
import { existsSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { AGENT, prepareAgents, step } from "../acp-agents.mjs";
import { checkout, runs, wait, workflowOf } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { connection, leftAfter, SSHD, startHosts } from "../ssh.mjs";
import { logsOf, standInClaude, told } from "../stand-in-claude.mjs";

export const about = "agents on SSH hosts, over ACP and the Claude Agent SDK, and what is left there of each";
export const env = everyFeature;
export const programs = [SSHD];

/** Agents over ACP that end by themselves, on the host with everything. */
const PLAYED = [
  ...["updates", "asks-for-files", "prints-junk", "dies", "is-killed", "stops-talking", "exits", "ends"],
  ...["fails-a-turn", "has-options", "tells-its-secrets", "tells-an-environment-secret", "has-no-secret"],
  ...["has-tools", "has-a-missing-tool", "has-a-hook", "has-a-gate", "is-not-there"],
];
/** The same on the one that has little, and on the one that does not answer. */
const ELSEWHERE = ["asks-bare-files", "tells-a-bare-secret", "is-gone"];

const CLAUDES = {
  plain: {},
  pooled: { sessionMode: "per-run" },
  checkpoints: { claudeCode: { fileCheckpoints: "on" } },
  reader: { claudeCode: { read: "orrery" } },
  warm: { claudeCode: { prewarm: 1 } },
  greeted: { env: { GREETING: "hello 'there'\n\"$HOME\" `id`" }, claudeCode: { settingSources: ["project", "user"] } },
  // It leaves a program behind, and does not go when its input ends.
  lingers: { env: { STAND_IN_STUBBORN: "1", STAND_IN_DESCENDANT: "1" } },
  secret: { env: { TOKEN: { secret: "key" } } },
  hooked: { nativeToolHook: "experimental" },
  missing: { command: "no-such-claude" },
  bare: { hostId: "bare" },
  gone: { hostId: "gone" },
};

/** Claude Code runs on hosts with Linux alone, for want of `/proc` and `flock`. Elsewhere this machine refuses it. */
const CLAUDE_RUNS = process.platform === "linux";
const played = ([id]) => CLAUDE_RUNS || !id.startsWith("claude-");

const RULES = {
  default: "ask",
  rules: [
    { match: { kind: "execute", titlePattern: "^echo no" }, decision: "deny" },
    { match: { kind: "execute", titlePattern: "^(echo (yes|hi)|true)$" }, decision: "allow" },
  ],
};

const note = (more = {}) => ({
  prompt: "Write a note.",
  produces: [{ kind: "note", name: "note", path: "notes/{{ run.id }}/note.md" }],
  ...more,
});
const WORKFLOWS = [
  // From one host to the other: each has the first's file.
  workflowOf("acp-files", {
    first: step("looks-around", note()),
    second: step("looks-around-bare", { inputs: [{ name: "note" }] }),
    third: step("looks-around", { prompt: "Look again.", inputs: [{ name: "note" }] }),
  }),
  workflowOf("acp-shared", {
    one: step("claude-pooled", { prompt: "hello one" }),
    two: step("claude-pooled", { prompt: "history" }),
    three: step("claude-pooled", { prompt: "history", fork: { from: "one" } }),
  }),
];

let hosts;

export async function prepare(workspace, home) {
  hosts = await startHosts(home);
  const { claude, signedOut } = standInClaude(home);
  const key = join(home, "key");
  writeFileSync(key, "secret-of-the-file\n", { mode: 0o600 });
  // A secret in the environment of a host is one that its login shell sets.
  writeFileSync(join(home, ".profile"), "export COMPARE_KEY=key-of-the-login-shell\n");
  const box = { hostId: "box" };
  const looks = { does: "looks-around", ...box };
  const server = (command) => ({ command, args: ["notes"] });
  prepareAgents(
    workspace,
    [
      ...["updates", "asks-for-files", "prints-junk", "dies", "is-killed", "stops-talking", "exits", "ends"],
      ...["fails-a-turn", "looks-around", "stops-when-told"],
      { id: "works-long", hostId: "quiet" },
      { id: "has-options", defaultModel: "large" },
      { id: "tells-its-secrets", env: { KEY: { secret: "key" }, PLAIN: "in 'the' open" } },
      { id: "tells-an-environment-secret", does: "tells-its-secrets", env: { KEY: { secret: "environment-key" } } },
      { id: "has-no-secret", ...looks, env: { KEY: { secret: "no-key" } } },
      { id: "has-tools", ...looks, capabilities: { mcpServers: { enable: ["tool", "echo"] } } },
      { id: "has-a-missing-tool", ...looks, capabilities: { mcpServers: { enable: ["no-tool"] } } },
      { id: "has-a-hook", ...looks, nativeToolHook: "experimental" },
      { id: "has-a-gate", ...looks, codexExecGate: "experimental" },
      { id: "is-not-there", command: join(home, "no-such-agent"), args: [] },
      { id: "ignores-a-cancel", does: "works-long", cancelGraceMs: 500, hostId: "quiet" },
      { id: "looks-around-bare", does: "looks-around", hostId: "bare" },
      { id: "asks-bare-files", does: "asks-for-files", hostId: "bare" },
      {
        id: "tells-a-bare-secret",
        does: "tells-its-secrets",
        hostId: "bare",
        env: { KEY: { secret: "bare-key" } },
      },
      { id: "is-gone", does: "looks-around", hostId: "gone" },
      { id: "claude-signed-out", ...claudeOf("signed-out", signedOut) },
      ...Object.entries(CLAUDES).map(([id, more]) => ({
        ...claudeOf(id, claude),
        ...more,
        id: `claude-${id}`,
      })),
    ].map((agent) => ({ ...box, ...(typeof agent === "string" ? { id: agent } : agent) })),
    WORKFLOWS,
    {
      hosts: hosts.hosts,
      workspace: { provider: "git-worktree", hostId: "box", repo: workspace, worktreeRoot: join(home, "worktrees") },
      secrets: {
        key: { host: "box", provider: "file", path: key },
        "environment-key": { host: "box", provider: "env", name: "COMPARE_KEY" },
        "no-key": { host: "box", provider: "file", path: join(home, "no-such-key") },
        "bare-key": { host: "bare", provider: "file", path: key },
      },
      capabilities: {
        mcpServers: { tool: server(claude), echo: server("/bin/echo"), "no-tool": server(join(home, "no-such-tool")) },
      },
    },
  );
  checkout(workspace, home);
}

const claudeOf = (id, command) => ({
  id: `claude-${id}`,
  name: `Claude ${id}`,
  driver: "claude-agent-sdk",
  command,
  args: [],
  permissions: RULES,
  cancelGraceMs: 500,
});

export async function session({ start: serve, workspace, home, record }) {
  try {
    await play({ serve, workspace, home, record });
  } finally {
    await hosts.close();
  }
}

async function play({ serve, workspace, home, record }) {
  let daemon = await serve();
  const {
    asked,
    answer,
    story,
    play: whole,
    begin,
  } = runs({
    daemon: () => daemon,
    record,
    // Claude plays `script`; without one, its step's own prompt.
    admission: (id, script = "") => {
      writeFileSync(join(home, "script"), script);
      return { workflowId: `acp-${id}` };
    },
  });
  const claude = join(home, "claude");
  const logOf = (id) => join(workspace, "acp", `${id}.jsonl`);
  const prompted = (id) => existsSync(logOf(id)) && readFileSync(logOf(id), "utf8").includes('"session/prompt"');
  const claudes = () => logsOf(home).filter((lines) => lines.some((line) => line.startsWith('{"in":{"type":"user"')));
  /** A run whose agent has its prompt and works on it. */
  const works = async (id, script) => {
    const before = claudes().length;
    const runId = await begin(id, script);
    const at = () => (id.startsWith("claude-") ? claudes().length > before : prompted(id));
    for (let left = 300; !at() && left > 0; left--) await wait(100);
    await wait(700);
    return runId;
  };
  /** Which agents are still on the hosts, a while after they should have gone. */
  const left = async (when, ms = 5_000) => {
    const still = await leftAfter(ms, home.slice(0, -"home".length), [AGENT, claude]);
    record(
      `left on the hosts ${when}`,
      still.map(([, program, does]) => (program === claude ? "Claude" : does)).sort(),
    );
  };

  await daemon.call("agents.list", {});
  for (const agentId of ["updates", "is-not-there", "exits", "asks-bare-files", "is-gone", "claude-plain"])
    await daemon.call("agents.ping", { agentId });
  for (const agentId of ["claude-missing", "claude-signed-out", "claude-bare", "claude-gone"])
    await daemon.call("agents.ping", { agentId });

  for (const id of [...PLAYED, ...ELSEWHERE]) await whole(id);
  await whole("files");
  await left("after agents over ACP");

  const called = (input) => `call ${JSON.stringify(input)}`;
  const bash = (command) => called({ name: "Bash", input: { command }, asks: true });
  for (const script of ["hello there", "tools /etc/hosts", "usage 0.91", "limit", "fail", "die", "eof", "audit word"])
    await whole("claude-plain", script);
  // Whatever it does on the other machine is a person's to allow, but not what a rule denies.
  for (const command of ["echo yes", "echo no", "make install"]) await whole("claude-plain", bash(command));
  if (CLAUDE_RUNS) {
    const refused = await begin("claude-plain", bash("make install"));
    const input = await asked(refused);
    await answer(input, { optionId: input.options.find(({ destructive }) => destructive).id, note: "Use make -n." });
    await story(refused);
  }
  for (const id of Object.keys(CLAUDES)) if (id !== "plain" && id !== "pooled") await whole(`claude-${id}`, "hello");
  await whole("claude-signed-out", "hello");
  await whole("shared");
  await left("after Claude");

  // A person ends them: one that stops, one that does not, and Claude in the same two ways.
  for (const [id, script] of [
    ["stops-when-told"],
    ["ignores-a-cancel"],
    ["claude-plain", "slow"],
    ["claude-plain", "wedge"],
    ["claude-lingers", "wedge"],
  ].filter(played)) {
    const runId = await works(id, script);
    await daemon.call("runs.cancel", { runId, reason: "Enough." });
    await story(runId);
    await left(`after ${id} was cancelled`);
  }

  // The connection breaks at this end, at the other, or the agent there ends. Or nothing breaks and all is silent.
  for (const [end, signal] of [
    ["client", "SIGKILL"],
    ["server", "SIGKILL"],
    ["agent", "SIGKILL"],
    ["server", "SIGSTOP"],
  ])
    for (const [id, script, ...agent] of [
      ["works-long", undefined, AGENT, logOf("works-long")],
      ["claude-lingers", "slow", claude],
    ].filter(played)) {
      for (const log of [logOf(id), `${logOf(id)}.worked`]) rmSync(log, { force: true });
      const runId = await works(id, script);
      const pid = connection(...agent)[end];
      record(`the ${end} of ${id} is there`, pid !== undefined);
      if (pid !== undefined) process.kill(pid, signal);
      await story(runId);
      if (pid !== undefined && signal === "SIGSTOP") process.kill(pid, "SIGCONT");
      await left(`after the ${end} of ${id} got ${signal}`);
    }

  // The daemon is killed, and the hosts are left alone with its agents. The next one takes the runs up.
  for (const log of [logOf("works-long"), `${logOf("works-long")}.worked`]) rmSync(log, { force: true });
  const orphans = [];
  for (const [id, script] of [["works-long"], ["claude-lingers", "slow"]].filter(played))
    orphans.push(await works(id, script));
  await daemon.stop("SIGKILL");
  await left("after the daemon was killed", 20_000);
  daemon = await serve();
  for (const runId of orphans) {
    await daemon.call("runs.recovery", { runId });
    await daemon.call("runs.resume", { runId });
    await daemon.call("runs.cancel", { runId, reason: "Enough." });
    await story(runId);
  }
  await daemon.call("runs.list", { limit: 100 });
  await daemon.call("agents.list", {});
  await daemon.stop();
  await left("at the end");

  logsOf(home).forEach((lines, i) => record(`Claude Code ${i + 1}`, told(lines).map(withoutChance)));
  rmSync(join(home, "claude-logs"), { recursive: true });
  // What each launch of Claude Code leaves on its host. The time of its last beat is told in the host's uptime.
  const launches = join(home, ".cache/orrery/claude-sdk");
  for (const name of existsSync(launches) ? readdirSync(launches) : [])
    if (/\.(beat|eof)$/.test(name)) writeFileSync(join(launches, name), "");
  // Git notes the second in which it made each branch.
  rmSync(join(workspace, ".git"), { recursive: true });
}

/** What a Claude Code notes, without the ports of its connection, which `sshd` tells it, and without process ids. */
function withoutChance({ env, pid: _, of: __, descendant, ...entry }) {
  for (const name of ["SSH_CLIENT", "SSH_CONNECTION"]) delete env?.[name];
  return { ...entry, ...(env && { env }), ...(descendant && { descendant: true }) };
}
