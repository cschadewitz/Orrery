// The peer tools and what each refusal says, from packages/agents/src/peer-tools.ts and peer-tool-policy.ts.
import { PEER_ERROR_CODES, PEER_LIMIT_DEFAULTS } from "../../../packages/core/src/index.ts";
import { peerRefusal, peerToolDefinitions } from "../../../packages/agents/src/peer-tools.ts";
import { PEER_TOOL_POLICY_REFUSALS } from "../../../packages/agents/src/peer-tool-policy.ts";

export default {
  definitions: { run: () => peerToolDefinitions(), cases: [{ name: "the five tools", input: null }] },
  refusal: {
    run: ({ code, limit }) => peerRefusal(code, limit),
    cases: [
      ...[...PEER_ERROR_CODES, "PEER_NO_TURN", "PEER_BAD_INPUT", "PEER_NOT_PARTICIPANT"].map((code) => ({
        name: code,
        input: { code },
      })),
      ...Object.keys(PEER_LIMIT_DEFAULTS).map((limit) => ({ name: limit, input: { code: "PEER_LIMIT", limit } })),
    ],
  },
  policy: { run: () => PEER_TOOL_POLICY_REFUSALS, cases: [{ name: "every refusal", input: null }] },
};
