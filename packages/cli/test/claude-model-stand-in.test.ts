// The stand-in model for a real Claude Code asks for a prompt's tool call once, whatever Claude Code
// adds to the conversation after the result.
import { afterEach, beforeEach, expect, it } from "vitest";
import { modelStandIn } from "./claude-model-stand-in.js";

let model: Awaited<ReturnType<typeof modelStandIn>>;
beforeEach(async () => {
  model = await modelStandIn();
});
afterEach(() => void model.server.close());

const answer = async (messages: unknown[]) => {
  const body = JSON.stringify({ model: "m", tools: [{ name: "Bash" }], messages });
  return (await fetch(`${model.url}/v1/messages`, { method: "POST", body })).text();
};

const prompt = { role: "user", content: [{ type: "text", text: 'CALL:{"name":"Bash","input":{"command":"true"}}' }] };
const called = { role: "assistant", content: [{ type: "tool_use", id: "t", name: "Bash", input: {} }] };
const result = { role: "user", content: [{ type: "tool_result", tool_use_id: "t", content: "ran" }] };
const sandbox = { role: "system", content: [{ type: "text", text: "## Bash command sandbox" }] };

it("calls the tool a prompt asks for, and is done once it has the result", async () => {
  expect(await answer([prompt, sandbox])).toContain("tool_use");
  expect(await answer([prompt, sandbox, called, result])).toContain("done: ran");
});

it("does not call it again when Claude Code repeats its sandbox notice after the result", async () => {
  const again = await answer([prompt, sandbox, called, result, sandbox]);
  expect(again).toContain("done: ran");
  expect(again).not.toContain("tool_use");
});
