// What an MCP server's definition digests to (#337).
import { mcpServerDefinitionDigest } from "../../../packages/agents/src/capability-use.js";

export default {
  digest: {
    run: mcpServerDefinitionDigest,
    cases: [
      { name: "bare", input: { command: "/usr/bin/x", args: [], env: {} } },
      {
        name: "sorted environment with a secret",
        input: { command: "gh mcp", args: ["a", 'é\n"'], env: { b: "2", TOKEN: { secret: "t" }, a: "1", Z: "" } },
      },
      {
        name: "numbered and astral names",
        input: { command: "x", args: ["1"], env: { 10: "a", 9: "b", "\u{1F600}": "c", "\uFFFD": "d" } },
      },
    ],
  },
};
