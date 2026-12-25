// Orrery's own tools inside Codex (#1173), from packages/agents/src/codex-app-server-orrery-tools.ts.
import {
  codexOrreryToolSpecs,
  numbered,
  ORRERY_READ_REFUSALS,
  ORRERY_STEP_REFUSALS,
  ORRERY_TOOL_REFUSALS,
} from "../../../packages/agents/src/codex-app-server-orrery-tools.ts";

const long = "x".repeat(1999) + "😀" + "y";
const many = Array.from({ length: 200 }, (_, i) => `${i} ${"z".repeat(1990)}`).join("\n");
const cases = {
  "one line": ["a", 1, 10],
  "from an offset": ["a\nb\nc\n", 2, 1],
  "an empty file": ["", 1, 10],
  "past the end": ["a\n", 5, 1],
  "a line end alone": ["\n", 1, 10],
  "blank lines at the end": ["a\n\n\n", 1, 10],
  "carriage returns": ["a\r\nb\r\r\nc\r", 1, 10],
  "the last line": ["a\nb\nc", 3, 1],
  "the largest numbers": ["a\nb", 1, Number.MAX_SAFE_INTEGER],
  "the largest offset": ["a\nb", Number.MAX_SAFE_INTEGER, 1],
  "a long line cut between the halves of a character": [`${long}\nb`, 1, 2],
  "more than one answer holds": [many, 3, 2000],
};
const peers = {
  tools: [
    {
      name: "peer_send",
      description: "Sends",
      inputSchema: { type: "object", properties: { to: { type: "string" } } },
    },
  ],
};

export default {
  specs: {
    run: ({ read, peers: offered }) => codexOrreryToolSpecs({ read, ...(offered ? { peers } : {}) }),
    cases: [
      { name: "the step tools", input: { read: false, peers: false } },
      { name: "with the read", input: { read: true, peers: false } },
      { name: "with the peer tools", input: { read: true, peers: true } },
    ],
  },
  refusals: {
    run: (of) =>
      Object.values({ read: ORRERY_READ_REFUSALS, step: ORRERY_STEP_REFUSALS, tool: ORRERY_TOOL_REFUSALS }[of]),
    cases: ["read", "step", "tool"].map((of) => ({ name: of, input: of })),
  },
  numbered: {
    run: ([content, offset, limit]) => numbered(content, offset, limit),
    cases: Object.entries(cases).map(([name, input]) => ({ name, input })),
  },
};
