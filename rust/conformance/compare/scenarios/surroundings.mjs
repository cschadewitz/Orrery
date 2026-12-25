/** The daemon where few have tried it: an odd folder, language, time zone, umask and environment. */
import { execFileSync } from "node:child_process";
import { chmodSync, mkdirSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { everyFeature } from "../features.mjs";
import { needsPosix } from "../systems.mjs";

export const about = "odd folder and file names, links, languages, time zones, umasks and environments";
export const env = everyFeature;

/** The workspace's own name. "é" is written in both of its forms. */
const ODD = '-a b\'c "d" %20#$HOME \u00e9 e\u0301 \u{1F600} \u0131';
const realOf = (workspace) => join(dirname(workspace), ODD);

const written = (kind, more = {}) => ({
  type: "agent",
  agent: { role: "builder" },
  prompt: `Write ${kind}.`,
  produces: [{ kind, name: kind, path: `n\u00f6tes/{{ vars.name }}/${kind} \u{1F600}.md` }],
  ...more,
});
/** Steps in a line, so that events have one possible order. */
const workflow = (id, steps) => {
  const ids = ["start", ...Object.keys(steps), "end"];
  return {
    id,
    name: id,
    version: "1",
    vars: { name: "it's 100% \u00e9 #1" },
    start: "start",
    nodes: { start: { type: "start" }, ...steps, end: { type: "end", outcome: "success" } },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
  };
};
/** By file name. Danish puts "aa" after "z", and what is sorted by language shows it. */
const WORKFLOWS = {
  "aa \u00e9.yaml": workflow("aa-last", { "z-note": written("z-note"), "aa-note": written("aa-note") }),
  "-[z]{x,y}.yaml": workflow("zebra", { note: { type: "set", vars: { note: "=vars.name" } } }),
  "50%20#\u{1F600}.yaml": workflow("capital", { note: { type: "set", vars: { note: "=vars.name" } } }),
};

/** What reaches a program of the workspace from the daemon's environment. */
const SEEN = ["TZ", "LANG", "LC_ALL", "HOME", "TMPDIR", "NO_COLOR", "COLUMNS", "XDG_STATE_HOME", "ODD"];
const PLAYBOOK = { "z-note": [{ body: SEEN.map((name) => `${name}: {env:${name}}`).join("\n") }] };

export function prepare(workspace, home) {
  needsPosix("its names hold characters that Windows refuses, and its hook is a shell script");
  // Whatever names the workspace by its old path finds it through a link.
  const real = realOf(workspace);
  renameSync(workspace, real);
  symlinkSync(ODD, workspace);

  const flows = join(real, "fl\u00f6ws [a] {b}");
  mkdirSync(flows);
  for (const [name, definition] of Object.entries(WORKFLOWS))
    writeFileSync(join(flows, name), JSON.stringify(definition, undefined, 2));
  const playbook = join(real, "demo-playbook.yaml");
  const kinds = Object.entries(PLAYBOOK).map(([kind, entries]) => `  ${kind}: ${JSON.stringify(entries)}\n`);
  writeFileSync(playbook, readFileSync(playbook, "utf8").replace(/^kinds:\n/m, `kinds:\n${kinds.join("")}`));

  const repo = join(real, "pr\u00f6ject 'one'");
  mkdirSync(repo);
  const identity = ["-c", "user.name=Compare", "-c", "user.email=compare@example.com"];
  const git = (...args) =>
    execFileSync("git", [...identity, ...args], {
      cwd: repo,
      env: {
        PATH: process.env.PATH,
        HOME: home,
        GIT_CONFIG_NOSYSTEM: "1",
        GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z",
        GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z",
      },
    });
  git("init", "--quiet", "--initial-branch=main");
  writeFileSync(join(repo, '\u00e9 \u{1F600} "quoted".md'), "# A project\n");
  git("add", ".");
  git("commit", "--quiet", "-m", "Begin");

  // Outside the workspace, where an agent could change it.
  const hooks = join(home, "h\u00f6oks #1");
  mkdirSync(hooks);
  mkdirSync(join(home, "t m'p"));
  const program = join(hooks, "what it's given.sh");
  const values = SEEN.map((name) => `$${name}`).join("|");
  // The names of all it is given, for which some have no fixed value, and what the others hold.
  writeFileSync(
    program,
    `#!/bin/sh
cat >/dev/null
{ env | cut -d= -f1 | LC_ALL=C sort; echo "${values}"; } >"${join(home, "seen")}"
echo '{"decision":"continue"}'
`,
  );
  chmodSync(program, 0o755);
  const hook = { id: "seen", event: "run.finished", command: { program, interpreter: "/bin/sh" } };

  const config = join(real, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace("version: 1", "version: 3")
      // One pattern as it is, one from the configuration's folder.
      .replace(
        /^workflows:\n/m,
        `workflows:\n  - "fl\u00f6ws [[]a[]] */[a5]*.yaml"\n  - ${JSON.stringify(join(real, "fl*/-*"))}\n`,
      )
      .replace(
        /^workspace:\n(?: {2}.*\n)+/m,
        `workspace:\n  provider: git-worktree\n  repo: ${JSON.stringify(repo)}\n` +
          `  worktreeRoot: ${JSON.stringify(join(real, "work trees"))}\n  isolateRoots: true\n`,
      )
      .concat(
        `secrets:\n  aa-token: { host: local, provider: env, name: ODD }\n`,
        `  z-token: { host: local, provider: env, name: NOT_SET }\n`,
        `hooks: ${JSON.stringify({ list: [hook] })}\n`,
      ),
  );
}

const over = ({ state }) => !["pending", "running"].includes(state);
const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

export async function session({ workspace, home, start, attempt }) {
  const real = realOf(workspace);
  /** A run to its end, unless it is not let in. */
  const play = async ({ call, until }, workflowId, key, vars) => {
    const { result } = await call("runs.admit", { workflowId, vars, idempotencyKey: `${key} ${workflowId}` });
    if (result?.state !== "accepted") return;
    const { runId } = result;
    await until("runs.get", { runId }, settled);
    await call("runs.events", { runId });
    await until("hooks.deliveries.list", { runId }, ({ deliveries }) => deliveries[0] && deliveries.every(over));
    const listed = await call("artifacts.list", { runId });
    for (const { id: artifactId } of listed.result.artifacts) await call("artifacts.get", { runId, artifactId });
  };
  const ask = async (daemon, key) => {
    const { call } = daemon;
    await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
    for (const method of ["config.get", "workflows.list", "agents.detect", "secrets.list", "hooks.list"])
      await call(method, {});
    await call("plan.get", { planId: "demo" });
    for (const id of ["aa-token", "z-token"]) await call("secrets.check", { id });
    for (const workflowId of ["zebra", "aa-last"]) await play(daemon, workflowId, key, {});
  };

  const odd = {
    TZ: "Asia/Kolkata",
    LANG: "da_DK.UTF-8",
    TMPDIR: join(home, "t m'p"),
    XDG_STATE_HOME: join(home, "st\u00e5te #1"),
    XDG_CONFIG_HOME: "not/absolute",
    NO_COLOR: "1",
    COLUMNS: "20",
    ODD: "a 'value' with $signs, \u00e9 and\na line",
  };
  const umask = (mask, then = "") => ["/bin/sh", "-c", `umask ${mask}; ${then} exec "$0" "$@"`];

  const first = await start({ args: ["--cwd", real], env: odd, through: umask("077") });
  const { hookRef } = (await first.must("hooks.list", {})).hooks[0];
  const { review } = await first.must("hooks.trust", { hookRef });
  const { definitionDigest, programDigest, interpreterPath } = review;
  await first.must("hooks.trust", { hookRef, reviewed: { definitionDigest, programDigest, interpreterPath } });
  const event = { version: 1, name: "run.finished", at: "2026-12-11T00:00:00.000Z", runId: "run-fixture" };
  const about = { id: "run-fixture", rootRunId: "run-fixture", workflowId: "zebra", workflowVersion: "1" };
  const payload = { status: "completed", outcome: "success", durationMs: 12 };
  await first.call("hooks.test", { hookRef, fixture: { event: { ...event, payload }, run: about } });
  await ask(first, "first");
  // A folder whose name is longer than a file system takes.
  await play(first, "aa-last", "long", { name: "\u00e9".repeat(200) });
  await first.stop();

  // Through the link, by a relative path, with little of what a daemon can count on: no git either.
  const bare = {
    TZ: "Nowhere/At_All",
    LANG: undefined,
    HOME: join(home, "nowhere"),
    TMPDIR: "",
    PATH: dirname(process.execPath),
    ODD: undefined,
  };
  const second = await start({
    args: ["--cwd", `../${basename(workspace)}/../${basename(workspace)}/`],
    env: bare,
    through: umask("000", "export ODD_BYTES=\"$(printf '\\377x')\"; exec <&-;"),
  });
  await ask(second, "second");
  await second.stop();

  const here = (folder) => ["--port", "0", "--cwd", folder];
  await attempt("serve in a file", here(join(real, "orrery.config.yaml")));
  await attempt("serve with a file for a home", here(real), {
    env: { HOME: join(real, "orrery.config.yaml") },
  });
  // A pattern without a wildcard is read as one all the same, where a backslash means the next character.
  const slashes = join(real, "back\\slash");
  mkdirSync(slashes);
  writeFileSync(join(slashes, "flow.yaml"), JSON.stringify(workflow("slashed", {})));
  writeFileSync(
    join(slashes, "orrery.config.yaml"),
    readFileSync(join(real, "orrery.config.yaml"), "utf8").replace(
      /^workflows:\n/m,
      `workflows:\n  - ${JSON.stringify(join(slashes, "flow.yaml"))}\n`,
    ),
  );
  await attempt("serve in a folder with a backslash", here(slashes));
  // The folder fits in a path, and the store's longer names do not.
  // A path has at most 4,096 bytes, and 1,024 on macOS.
  const longest = process.platform === "darwin" ? 918 : 3_990;
  let far = join(home, "far");
  while (Buffer.byteLength(far) < longest - 240) far = join(far, "\u00e9".repeat(100));
  far = join(far, "f".repeat(longest - Buffer.byteLength(far)));
  mkdirSync(far, { recursive: true });
  writeFileSync(join(far, "orrery.config.yaml"), "version: 1\n");
  await attempt("serve in a folder at the end of a very long path", here(far));
  rmSync(join(home, "far"), { recursive: true });

  // The agent's own log quotes its prompts as YAML, folded wherever a line is full: within an id too.
  const prompts = join(real, ".orrery-demo/prompts.jsonl");
  writeFileSync(prompts, readFileSync(prompts, "utf8").replace(/\\\\\\n */g, ""));
}
