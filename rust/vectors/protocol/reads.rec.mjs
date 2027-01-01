// What the read methods' protocol files compute: artifact media types, agent kinds, the runs.list cursor,
// draft graph keys and the presentation of configuration keys.
import {
  agentKindOf,
  CONFIG_PRESENTATION,
  compareRunsListOrder,
  configPresentationFor,
  draftGraphKey,
  isAfterRunsListCursor,
  isTextMediaType,
  needsOwnConfigPresentation,
  parseRunsListCursor,
  runsListCursor,
  withConfigPresentation,
} from "@orrery/protocol";

const meta = { acceptsAbsent: true, acceptsNull: false, visibility: "non-secret", default: { state: "none" } };
const scalar = (path) => ({ ...meta, kind: "scalar", field: { path, type: "string", required: false } });
const object = (fields) => ({ ...meta, kind: "object", fields });
const adapter = (path) => ["node", [path]];
const at = (createdAt, id) => ({ createdAt, id });
const T1 = "2026-10-01T10:00:00.000Z";
const T2 = "2026-10-01T10:00:00.001Z";
const rows = [at(T1, "run_a"), at(T1, "run_B"), at(T1, "run_b"), at(T2, "run_a"), at("2026-10-01T10:00:00Z", "run_a")];
const cursors = [
  ...rows.map(runsListCursor),
  ...["", "|", `${T1}|`, "|run_a", "yesterday|run_a", `${T1}|a|b`, "2026-10-01|run_a", "Oct 1, 2026 UTC|run_a", T1],
];

export default {
  "text-media": {
    run: isTextMediaType,
    cases: [
      "text/plain",
      "TEXT/Markdown; charset=utf-8",
      " application/json ",
      "application/json;charset=utf-8",
      "application/vnd.api+json",
      "image/svg+xml",
      "application/x+yaml; a=b",
      "application/x-ndjson",
      "application/x-sh",
      "application/x-patch",
      "application/octet-stream",
      "image/png",
      "application/jsonp",
      "",
      ";text/plain",
    ].map((input) => ({ input })),
  },
  "agent-kind": {
    run: ([type, command, args]) => agentKindOf(type, command, args),
    cases: [
      ["acp", "claude-agent-acp"],
      ["acp", "claude-code-acp"],
      ["acp", " /usr/local/bin/codex-acp "],
      ["acp", "C:\\Tools\\gemini.cmd"],
      ["acp", "/opt/opencode/OpenCode.exe"],
      ["acp", "pi-acp"],
      ["acp", "pi.exe.cmd"],
      ["acp", "copilot.sh"],
      ["acp", "cline.mjs"],
      ["acp", "/opt/claude/"],
      ["acp", ".exe"],
      ["acp", ""],
      ["acp", "constructor"],
      ["acp", "__proto__"],
      ["orrery-daemon", ""],
      ["orrery-daemon", "codex"],
      ...[
        adapter("/x/node_modules/@agentclientprotocol/codex-acp/dist/index.js"),
        adapter(" /x/node_modules/@zed-industries/claude-code-acp/dist/index.js\n"),
        adapter("/x/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js"),
        adapter("/x/node_modules/@agentclientprotocol/copilot/dist/index.js"),
        adapter("/x/node_modules/@agentclientprotocol/constructor/dist/index.js"),
        adapter("/x/node_modules/@agentclientprotocol/codex-acp/dist/index.js.bak"),
        adapter("/x/node_modules/@someone/codex-acp/dist/index.js"),
        adapter("codex"),
        ["C:\\nodejs\\Node.EXE", ["C:\\npm\\node_modules\\@agentclientprotocol\\codex-acp\\dist\\index.js"]],
        ["node", ["--inspect", "/x/node_modules/@agentclientprotocol/codex-acp/dist/index.js"]],
        ["node", []],
        ["bun", ["/x/node_modules/@agentclientprotocol/codex-acp/dist/index.js"]],
      ].map(([command, args]) => ["acp", command, args]),
    ].map((input) => ({ input })),
  },
  "runs-cursor": {
    run: (cursor) => parseRunsListCursor(cursor) ?? null,
    cases: cursors.map((input) => ({ input })),
  },
  "runs-order": {
    run: ([a, b]) => Math.sign(compareRunsListOrder(a, b)),
    cases: rows.flatMap((a) => rows.map((b) => ({ input: [a, b] }))),
  },
  "runs-after": {
    run: ([row, cursor]) => isAfterRunsListCursor(row, cursor),
    cases: rows.flatMap((row) => cursors.map((cursor) => ({ input: [row, cursor] }))),
  },
  "graph-key": {
    run: draftGraphKey,
    cases: [
      [],
      [{ node: "loop" }],
      [
        { node: "fan", branch: "a" },
        { node: "each", forEach: true },
      ],
      [
        { node: "fan", branch: "" },
        { node: "x", branch: "b", forEach: true },
      ],
    ].map((input) => ({ input })),
  },
  presentation: {
    run: (spelling) => {
      const found = configPresentationFor(spelling);
      return {
        ...(found && {
          presentation: {
            label: found.label,
            tier: found.tier,
            ...(found.group !== undefined && { group: found.group }),
            ...(found.help !== undefined && { help: found.help }),
          },
        }),
        needsOwn: needsOwnConfigPresentation(spelling),
      };
    },
    cases: [
      ...Object.keys(CONFIG_PRESENTATION),
      ...["", "nothing", "agents[]", "agents[].nothing", "agents[].args[]", "roles.*", "secrets.*"],
      ...["experimental.*", "experimental.x.y[]", "plugins[]", "plugins[].module", "a.b.*", "[]", "*"],
    ].map((input) => ({ input })),
  },
  "with-presentation": {
    run: withConfigPresentation,
    cases: [
      object({
        agents: {
          ...meta,
          kind: "array",
          item: {
            ...meta,
            kind: "union",
            discriminator: "type",
            branches: { local: object({ command: scalar("agents[].command") }), other: scalar("agents[]") },
          },
        },
        roles: { ...meta, kind: "record", value: scalar("roles") },
        plugins: { ...meta, kind: "array", item: object({ module: scalar("plugins[].module") }) },
      }),
    ].map((input) => ({ input })),
  },
};
