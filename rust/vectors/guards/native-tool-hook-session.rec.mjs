// What Orrery gives Codex to run as its hook (#705, #1026), and how it is trusted.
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

export default {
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
    cases: ["/bin/bash", "/usr/bin/zsh", "/bin/sh", "/bin/dash", "/usr/bin/fish", "bash", "", "/bin/bash/", "/x/BASH"].map(
      (input) => ({ input }),
    ),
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
