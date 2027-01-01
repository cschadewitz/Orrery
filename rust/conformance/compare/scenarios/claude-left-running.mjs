/**
 * What Claude Code leaves running: where a daemon died without closing it, and the next one stops it before it goes on
 * with a run; where a step is cancelled, and Claude Code with all it started has to go; and where its turn ends well,
 * and what it started stays. Each daemon also finds the launches that the other one recorded.
 */
import { existsSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { checkout, configure, runs, step, wait, workflowOf } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { logsOf, standInClaude } from "../stand-in-claude.mjs";
import { needsLinux } from "../systems.mjs";

export const about = "Claude Code left running by a daemon that died, by a cancelled step and by one that ended well";
export const env = everyFeature;

const DESCENDANT = { STAND_IN_DESCENDANT: "1" };
/** Two that go on after their input has ended, one of them after SIGTERM too, and one that goes on for nothing. */
const AGENTS = {
  lingers: { env: { ...DESCENDANT, STAND_IN_STUBBORN: "term" } },
  stubborn: { env: { ...DESCENDANT, STAND_IN_STUBBORN: "1" } },
  usual: { env: DESCENDANT },
  spare: { env: { STAND_IN_STUBBORN: "term" }, claudeCode: { prewarm: 1 } },
};

export function prepare(workspace, home) {
  needsLinux("a launch of Claude Code is marked and written down there alone");
  const { claude } = standInClaude(home);
  const agents = Object.entries(AGENTS).map(([id, more]) => ({
    id,
    name: `Claude ${id}`,
    type: "acp",
    driver: "claude-agent-sdk",
    command: claude,
    permissions: { default: "ask", rules: [] },
    cancelGraceMs: 500,
    ...more,
  }));
  const works = (id, prompt) => workflowOf(`claude-${id}-${prompt}`, { work: step(id, { prompt }) });
  configure(
    workspace,
    agents,
    Object.keys(AGENTS).flatMap((id) => ["hello", "wedge"].map((prompt) => works(id, prompt))),
  );
  checkout(workspace, home);
}

const alive = (pid) => {
  try {
    // One that has ended and that nobody has waited for is no longer running.
    return !/^State:\s+Z/m.test(readFileSync(`/proc/${pid}/status`, "utf8"));
  } catch {
    return false;
  }
};
/** When it started, in ticks of the clock since the computer did. */
const startOf = (pid) => readFileSync(`/proc/${pid}/stat`, "utf8").split(") ").at(-1).split(" ")[19];
const until = async (holds, what) => {
  for (let left = 300; !holds(); left--) {
    if (left === 0) throw new Error(`this never came to be: ${what}`);
    await wait(50);
  }
};

export async function session({ start, workspace, home, record }) {
  const launches = join(workspace, ".orrery", "private-execution", "tool-hooks", "claude-launches");
  const recorded = () => (existsSync(launches) ? readdirSync(launches).sort() : []);
  let daemon;
  const { begin, story } = runs({
    daemon: () => daemon,
    record,
    admission: (id, prompt) => ({ workflowId: `claude-${id}-${prompt}` }),
  });

  /** Every Claude Code that was started so far, but not those that only said whether they are signed in. */
  const started = () =>
    logsOf(home).map((lines) => {
      const entries = lines.map((line) => JSON.parse(line));
      return {
        pid: entries[0].pid,
        marker: entries[0].env.ORRERY_CLAUDE_SDK_LAUNCH,
        descendant: entries.find((entry) => entry.descendant)?.descendant,
        prompted: entries.some((entry) => entry.in?.type === "user"),
        sigterm: entries.some((entry) => entry.sigterm),
      };
    });
  const seen = new Set();
  /** The one that was started since the last look and was given a prompt. */
  const latest = async () => {
    const fresh = () => started().find(({ pid, prompted }) => prompted && !seen.has(pid));
    await until(fresh, "a Claude Code with a prompt");
    const one = fresh();
    seen.add(one.pid);
    return one;
  };
  const left = [];
  const state = ({ pid, descendant }) => ({ claude: alive(pid), descendant: descendant && alive(descendant) });
  /** What the daemon wrote down of a launch, with names for the processes and the time they started. */
  const noted = ({ pid, marker }, owner) => {
    const {
      claude,
      owner: by,
      boot,
      pidNamespace,
      ...rest
    } = JSON.parse(readFileSync(join(launches, `${marker}.json`), "utf8"));
    const same = (process, id) => process.pid === id && process.start === startOf(id);
    return {
      ...rest,
      claude: same(claude, pid),
      owner: same(by, owner),
      boot: boot === readFileSync("/proc/sys/kernel/random/boot_id", "utf8").trim(),
      pidNamespace: /^pid:\[\d+\]$/.test(pidNamespace),
    };
  };

  for (const [first, second] of [
    ["node", undefined],
    [undefined, "node"],
  ]) {
    daemon = await start({ by: first });
    const cut = {};
    for (const id of ["lingers", "stubborn"]) {
      const runId = await begin(id, "wedge");
      const claude = await latest();
      left.push(claude);
      record(`${id}: the launch that was written down`, noted(claude, daemon.pid));
      cut[id] = { runId, claude };
    }
    // It looks at the program of each while that works already.
    await daemon.says("the Claude Code this session runs is not one Orrery verified", 2);
    await daemon.stop("SIGKILL");
    for (const [id, { claude }] of Object.entries(cut)) record(`${id}: its daemon died`, state(claude));

    // One that only reads stops nothing: another daemon may be at work here.
    daemon = await start({ by: first, args: ["--read-only"] });
    for (const [id, { claude }] of Object.entries(cut)) record(`${id}: a daemon that only reads`, state(claude));
    await daemon.stop();

    // Beside the launches lies what is none. Only what surely names nobody any more goes.
    const real = JSON.parse(readFileSync(join(launches, `${cut.lingers.claude.marker}.json`), "utf8"));
    const here = { pid: process.pid, start: startOf(process.pid) };
    const beside = {
      "no JSON": "{",
      "another version": { ...real, version: 2 },
      "a process id that would name a group": { ...real, claude: { ...real.claude, pid: -real.claude.pid } },
      "another start of the computer": { ...real, boot: "00000000-0000-0000-0000-000000000000" },
      "another container": { ...real, pidNamespace: "pid:[1]" },
      "a Claude Code without that marker": { ...real, claude: here },
      "a Claude Code whose process id is another's now": { ...real, claude: { ...here, start: "1" } },
      "a daemon that runs": { ...real, owner: here },
    };
    const names = Object.fromEntries(Object.keys(beside).map((what, i) => [what, `${`${i}`.repeat(32)}.json`]));
    for (const [what, content] of Object.entries(beside))
      writeFileSync(join(launches, names[what]), typeof content === "string" ? content : JSON.stringify(content));
    writeFileSync(join(launches, "notes.json"), JSON.stringify(real));

    daemon = await start({ by: second });
    for (const [id, { claude }] of Object.entries(cut)) {
      record(`${id}: the next daemon serves`, state(claude));
      record(`${id}: it was asked to end`, started().find(({ pid }) => pid === claude.pid).sigterm);
    }
    const kept = recorded();
    record(
      "what is still written down",
      Object.keys(names).filter((what) => kept.includes(names[what])),
    );
    record("what is no launch by its name", kept.includes("notes.json"));
    record(
      "launches still written down",
      Object.values(cut).filter(({ claude }) => kept.includes(`${claude.marker}.json`)).length,
    );
    for (const { runId } of Object.values(cut)) await daemon.call("runs.get", { runId });
    await daemon.stop();
    for (const name of recorded()) rmSync(join(launches, name));
  }

  daemon = await start();
  // Cancelled in the middle of a turn that never ends: all of it goes.
  for (const id of ["usual", "stubborn"]) {
    const runId = await begin(id, "wedge");
    const claude = await latest();
    left.push(claude);
    await daemon.call("runs.cancel", { runId });
    await story(runId);
    await until(() => !alive(claude.pid), `${id} has ended`);
    await until(() => !recorded().includes(`${claude.marker}.json`), `${id} is no longer written down`);
    record(`${id}: cancelled`, state(claude));
  }
  // A turn that ends well: what Claude Code started for the person stays.
  for (const id of ["usual", "lingers"]) {
    await story(await begin(id, "hello"));
    const claude = await latest();
    left.push(claude);
    await until(() => !alive(claude.pid), `${id} has ended`);
    await until(() => !recorded().includes(`${claude.marker}.json`), `${id} is no longer written down`);
    record(`${id}: its turn ended well`, state(claude));
  }

  // The one that was started ahead, for the next step, is written down like the rest and stopped like them.
  const before = started().length;
  await story(await begin("spare", "hello"));
  await latest();
  await until(() => started().length >= before + 2, "a spare Claude Code");
  const spare = started().find(({ pid, prompted }) => !prompted && alive(pid));
  await until(() => recorded().includes(`${spare.marker}.json`), "the spare is written down");
  record("the spare: the launch that was written down", noted(spare, daemon.pid));
  await daemon.stop("SIGKILL");
  record("the spare: its daemon died", state(spare));
  daemon = await start();
  record("the spare: the next daemon serves", state(spare));
  await daemon.stop();
  record("launches written down at the end", recorded());

  // Each launch has a log of its own under a random name; what they were told is compared in `claude`.
  rmSync(join(home, "claude-logs"), { recursive: true });
  for (const { descendant } of left) if (descendant && alive(descendant)) process.kill(descendant, "SIGKILL");
}
