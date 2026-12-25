// What Orrery gives Codex to run as its hook (#705, #1026), and how it is trusted.
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  codexFailClosedLine,
  codexHookConfig,
  codexHookListProblem,
  codexHookSessionFlags,
  codexHookShell,
  codexHookTrustHash,
  codexPreToolHookCommand,
  CLAUDE_ADAPTER_NAMES,
  CLAUDE_HOOK_VERIFIED_PAIRS,
  CLAUDE_HOOK_VERIFIED_PLATFORMS,
  CODEX_ADAPTER_NAMES,
  CODEX_HOOK_VERIFIED_PAIRS,
  CODEX_HOOK_VERIFIED_PLATFORMS,
  nativeToolHookNotQualified,
  nativeToolHookRefused,
  nativeToolHookRequested,
  nativeToolHookSession,
} from "../../../packages/agents/src/native-tool-hook-session.js";

const COMMANDS = ["'/opt/orrery' 'x'", `it's "quoted" \\ and\ttabbed`, "ünï😀\u2028\u007f", ""];
const PLACES = [
  ["/opt/orrery/orrery-daemon", "__claude-pre-tool-hook", "/c/x.json"],
  ["/opt/it's here/$HOME `id`", "a\nb", "/c/ü.json"],
];
const OURS = {
  key: "/<session-flags>/config.toml:pre_tool_use:0:0",
  eventName: "preToolUse",
  command: "c",
  matcher: "*",
  enabled: true,
  trustStatus: "trusted",
  currentHash: "sha256:1",
};

const refusal = (error) => error && { code: error.code, message: error.message, details: error.details };

/**
 * One session taken through `steps`, with what the machine and the agent would say given by the case.
 * What differs from run to run is written as `@` (the test's directory), `#` (an id or the hash of a
 * command with that directory in it) and 0 (a time).
 */
async function session(given) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "orrery-vectors-session-")));
  const run = new AbortController();
  const ended = new AbortController();
  const answer = (value, otherwise) => async () => {
    if (value !== "never") return value === undefined ? otherwise : value;
    if (given.end === "run") run.abort();
    if (given.end === "session") ended.abort();
    return new Promise(() => {});
  };
  const hook = nativeToolHookSession({
    agentId: "an-agent",
    permissions: { rules: [] },
    permissionFiles: [],
    workspaceCwd: dir,
    contextDir: join(dir, "hooks"),
    runtime: "/opt/orrery-daemon",
    script: "__claude-pre-tool-hook",
    platform: given.platform ?? "linux",
    arch: given.arch ?? "x64",
    imageDigest: answer(given.image, { sha256: "0".repeat(64) }),
    codexProcess: answer(given.process, { pid: 77 }),
    codexEnvironment: answer(given.environment, {}),
    codexShell: () => given.shell ?? { error: "no shell here" },
    codexAdmissionDeadlineMs: given.end === "deadline" ? 20 : 30_000,
    agentEnv: given.codexConfig === undefined ? {} : { CODEX_CONFIG: given.codexConfig },
    signal: run.signal,
  });
  let command;
  let file;
  const ext = async (method, params) => {
    if (given.listed === "refused") throw new Error(`no ${method} ${JSON.stringify(params)}`);
    return given.listed === undefined ? { hooks: [{ ...OURS, command }] } : answer(given.listed)();
  };
  const steps = {
    prepare: async () => {
      const { env } = await hook.prepare();
      if (env.CODEX_CONFIG) command = JSON.parse(env.CODEX_CONFIG).hooks.PreToolUse[0].hooks[0].command;
      return Object.keys(env);
    },
    meta: async () => {
      const meta = await hook.sessionMeta(given.agent, ext, 42, ended.signal);
      file = meta?.claudeCode.options.settings.hooks.PreToolUse[0].hooks[0].args[1];
      return meta ?? null;
    },
    report: async () => writeFileSync(`${file}.runtime.json`, given.report) ?? null,
    verify: async () => (await hook.verifyRuntime()) ?? null,
    appServer: async () => ((command = hook.codexAppServer().command), null),
    admit: async () => (await hook.codexAppServer().admit(given.pid ?? undefined, ended.signal)) ?? null,
    cleanup: async () => (await hook.cleanup()) ?? null,
  };
  const seen = [];
  // The deadline's own timer lets Node end while nothing else is waited for.
  const awake = setInterval(() => {}, 1000);
  try {
    for (const step of given.steps) {
      const result = await steps[step]().then(
        (value) => ({ value }),
        (error) => ({ error: refusal(error) }),
      );
      seen.push({ step, ...result, status: hook.status() });
    }
    const text = JSON.stringify(seen)
      .replaceAll(dir, "@")
      .replace(/[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}/g, "#")
      .replace(/"elapsedMs":\d+/g, '"elapsedMs":0');
    return JSON.parse(text);
  } finally {
    clearInterval(awake);
    rmSync(dir, { recursive: true });
  }
}

const CLAUDE = { name: "@agentclientprotocol/claude-agent-acp", version: "0.109.1" };
const CODEX = { name: "@agentclientprotocol/codex-acp", version: "2.18.0" };
const image = (pairs) => ({ sha256: pairs[0].images["linux-x64"] });
const TRUE = { program: "/bin/true", args: [] };

function* sessions() {
  const meta = ["prepare", "meta"];
  yield {
    name: "nothing prepared",
    input: { agent: CLAUDE, steps: ["meta", "verify", "appServer", "admit", "cleanup"] },
  };
  yield { name: "an agent that says nothing", input: { steps: meta } };
  yield { name: "another adapter", input: { agent: { name: "gemini", version: "1" }, steps: meta } };
  for (const agent of [CLAUDE, CODEX]) {
    yield { name: `${agent.name}, another version`, input: { agent: { ...agent, version: "0.0.1" }, steps: meta } };
    for (const platform of ["darwin", "win32"])
      yield { name: `${agent.name} on ${platform}`, input: { agent, platform, steps: meta } };
    yield { name: `${agent.name} on arm64`, input: { agent, arch: "arm64", steps: meta } };
  }
  yield {
    name: "Claude's other name",
    input: { agent: { ...CLAUDE, name: "@zed-industries/claude-code-acp" }, steps: meta },
  };
  const verify = [...meta, "report", "verify"];
  const report = JSON.stringify({ version: 1, pid: 77 });
  yield { name: "Claude Code that did not report", input: { agent: CLAUDE, steps: [...meta, "verify"] } };
  for (const text of ["", "{", "{}", '{"version":2,"pid":77}', '{"version":1,"pid":"77"}', '{"version":"1","pid":77}'])
    yield { name: `Claude Code that reported ${text}`, input: { agent: CLAUDE, report: text, steps: verify } };
  for (const [name, input] of Object.entries({
    "another Claude Code": { report },
    "a Claude Code that is gone": { report, image: { error: "process 77 is gone" } },
    "the verified Claude Code": { report, image: image(CLAUDE_HOOK_VERIFIED_PAIRS) },
  }))
    yield { name, input: { agent: CLAUDE, ...input, steps: [...verify, "verify", "cleanup", "verify", "cleanup"] } };
  const codex = { agent: CODEX, image: image(CODEX_HOOK_VERIFIED_PAIRS), steps: [...meta, "verify", "cleanup"] };
  for (const [name, input] of Object.entries({
    "Codex whose own config has hooks": { codexConfig: '{"hooks":{}}' },
    "Codex whose own config is not one": { codexConfig: "[]" },
    "an adapter without a list": { listed: "refused" },
    "an adapter that lists nothing": { listed: null },
    "an adapter that lists no hook": { listed: { hooks: [] } },
    "an adapter that lists another hook": { listed: { hooks: [{ ...OURS, command: "other" }] } },
    "an adapter that never lists": { listed: "never", end: "deadline" },
    "no Codex under the adapter": { process: { error: "no Codex app-server runs under the adapter" } },
    "another Codex": { image: { sha256: "0".repeat(64) } },
    "a Codex that is gone": { image: { error: "process 77 is gone" } },
    "a Codex whose environment cannot be read": { environment: { error: "it is gone" } },
    "an account without a known shell": {},
    "a shell that runs nothing": { shell: TRUE },
    "a shell that is not there": { shell: { program: "/no/such/shell", args: ["-c"] } },
    "a deadline that passes": { environment: "never", end: "deadline" },
    "a session that ends": { environment: "never", end: "session" },
    "a run that is cancelled": { environment: "never", end: "run" },
    "a run that is cancelled while Codex is attested": { image: "never", end: "run" },
    "a session that ends while Codex is looked for": { process: "never", end: "session" },
  })) {
    yield { name, input: { ...codex, ...input } };
    if (input.environment || input.shell || Object.keys(input).length === 0)
      yield { name: `the app-server: ${name}`, input: { pid: 4242, ...input, steps: ["prepare", "admit", "cleanup"] } };
  }
  yield { name: "the app-server without a process", input: { steps: ["prepare", "appServer", "admit"] } };
  yield {
    name: "the app-server on a Mac",
    input: { platform: "darwin", steps: ["prepare", "appServer"], codexConfig: '{"hooks":{}}' },
  };
}

export default {
  session: { run: session, cases: sessions },
  line: { run: codexFailClosedLine, cases: COMMANDS.map((input) => ({ input })) },
  command: { run: (words) => codexPreToolHookCommand(...words), cases: PLACES.map((input) => ({ input })) },
  hash: {
    run: ({ command, seconds }) => codexHookTrustHash(command, seconds),
    cases: COMMANDS.map((command) => ({ input: { command, seconds: 30 } })),
  },
  flags: { run: codexHookSessionFlags, cases: COMMANDS.map((input) => ({ input })) },
  config: {
    run: ({ base, command }) => codexHookConfig(base ?? undefined, command) ?? null,
    *cases() {
      for (const base of [
        null,
        "",
        " ",
        "{}",
        "[]",
        "[1]",
        "null",
        "1",
        "{",
        '{"hooks":{}}',
        '{"hooks":null}',
        '{"model":"m","web_search":"live","z":[1.50,{"b":1,"a":2}]}',
        '{"nested":{"hooks":1}}',
      ])
        for (const command of COMMANDS.slice(0, 2)) yield { input: { base, command } };
    },
  },
  listed: {
    run: (listed) => codexHookListProblem(listed, "c") ?? null,
    *cases() {
      for (const listed of [null, 1, "x", [], {}, { hooks: null }, { hooks: {} }, { hooks: [] }, { hooks: [null] }])
        if (!Array.isArray(listed?.hooks) || !listed.hooks.includes(null)) yield { input: listed };
      yield { name: "ours", input: { hooks: [OURS] } };
      yield { name: "ours, twice", input: { hooks: [OURS, OURS] } };
      yield { name: "ours, among others", input: { hooks: [{ key: "other" }, OURS] } };
      for (const key of Object.keys(OURS)) {
        const { [key]: _, ...without } = OURS;
        yield { name: `no ${key}`, input: { hooks: [without] } };
        for (const value of [null, "other", "untrusted", true, false, 1])
          yield { input: { hooks: [{ ...OURS, [key]: value }] } };
      }
    },
  },
  shell: {
    run: (shell) => codexHookShell(shell),
    cases: [
      "/bin/bash",
      "/usr/bin/zsh",
      "/bin/sh",
      "/bin/dash",
      "/usr/bin/fish",
      "bash",
      "",
      "/bin/bash/",
      "/x/BASH",
    ].map((input) => ({ input })),
  },
  refusals: {
    run: (nativeToolHook) => {
      const agent = { id: "an-agent", nativeToolHook: nativeToolHook ?? undefined };
      return {
        requested: nativeToolHookRequested(agent),
        notQualified: refusal(nativeToolHookNotQualified(agent)) ?? null,
        outsideFactory: refusal(nativeToolHookRefused(agent, "outside-factory")) ?? null,
        remoteDelegation: refusal(nativeToolHookRefused(agent, "remote-delegation")) ?? null,
      };
    },
    cases: [null, "off", "on", "experimental"].map((input) => ({ input })),
  },
  verified: {
    run: () => ({
      claude: [CLAUDE_ADAPTER_NAMES, CLAUDE_HOOK_VERIFIED_PAIRS, CLAUDE_HOOK_VERIFIED_PLATFORMS],
      codex: [CODEX_ADAPTER_NAMES, CODEX_HOOK_VERIFIED_PAIRS, CODEX_HOOK_VERIFIED_PLATFORMS],
    }),
    cases: [{ name: "all", input: null }],
  },
};
