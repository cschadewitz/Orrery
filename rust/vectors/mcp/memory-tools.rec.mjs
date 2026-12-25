// What an agent is told when a call to one of Orrery's memory tools is refused on a route that answers
// them in Orrery's process (#1815).
import { MEMORY_TOOL_POLICY_REFUSALS } from "../../../packages/agents/src/memory-tools-in-process.ts";

export default {
  policy: { run: () => MEMORY_TOOL_POLICY_REFUSALS, cases: [{ name: "every refusal", input: null }] },
};
