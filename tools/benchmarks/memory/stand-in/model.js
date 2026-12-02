/**
 * The memory benchmark's stand-in model, as an Anthropic Messages endpoint (#1388, #1390): a
 * deterministic answer to every model call, so a benchmark run can be repeated exactly and costs
 * nothing. What it decides is in script.js; this file is how the decision is put on the wire.
 *
 * Two agents talk to it. The stand-in agent (agent.js) asks for a whole answer and has a
 * `write_file` tool. Claude Code asks for a stream and has a `Write` tool that takes an absolute
 * path. The answer is built once and sent in the shape that was asked for, with the write tool
 * the call offered.
 *
 * Claude Code offers the model a memory of its own by naming a directory in its system prompt
 * and loading that directory's `MEMORY.md` into every new session. When a request has something
 * to remember (`remember` in its script) and the directory is offered, the model writes its notes
 * there, as a model told about the directory would. When it is not offered there is nowhere to
 * write them, and nothing is written.
 *
 * Claude Code also makes calls that are not a step's work: it asks for a session title, for
 * one. Such a call offers no write tool, or carries no step of the benchmark's workflows, and is
 * answered with a line of text; it never moves the script on.
 */
import { isAbsolute, join } from "node:path";
import { STAND_IN_MODEL, scriptOf } from "./script.js";

export { STAND_IN_MODEL, prng } from "./script.js";

/** The write tools this face knows, by name: how one file write is asked for with each. */
const WRITE_TOOLS = {
  // The stand-in agent's: a path in the workspace.
  write_file: (file, content) => ({ path: file, content }),
  // Claude Code's: an absolute path, so a workspace path is put under the repository.
  Write: (file, content, repository) => ({
    file_path: isAbsolute(file) || !repository ? file : join(repository, file),
    content,
  }),
};

/** How Claude Code's system prompt names the directory of its auto memory (2.1.330). */
const MEMORY_DIRECTORY = /You have a persistent file-based memory at `([^`]+)`/;

function textOf(content) {
  if (typeof content === "string") return content;
  return (content ?? [])
    .map((block) => {
      if (block.type === "text") return block.text ?? "";
      if (block.type === "tool_result") return typeof block.content === "string" ? block.content : "";
      if (block.type === "tool_use") return JSON.stringify(block.input ?? {});
      return "";
    })
    .join("\n");
}

/** A whole Messages answer as the events of a stream, in the order the API sends them. */
function eventsOf(message) {
  const events = [
    {
      event: "message_start",
      data: {
        type: "message_start",
        message: {
          ...message,
          content: [],
          stop_reason: null,
          usage: { input_tokens: message.usage.input_tokens, output_tokens: 0 },
        },
      },
    },
  ];
  message.content.forEach((block, index) => {
    const tool = block.type === "tool_use";
    events.push({
      event: "content_block_start",
      data: {
        type: "content_block_start",
        index,
        content_block: tool ? { ...block, input: {} } : { type: "text", text: "" },
      },
    });
    events.push({
      event: "content_block_delta",
      data: {
        type: "content_block_delta",
        index,
        delta: tool
          ? { type: "input_json_delta", partial_json: JSON.stringify(block.input) }
          : { type: "text_delta", text: block.text },
      },
    });
    events.push({ event: "content_block_stop", data: { type: "content_block_stop", index } });
  });
  events.push({
    event: "message_delta",
    data: {
      type: "message_delta",
      delta: { stop_reason: message.stop_reason, stop_sequence: null },
      usage: { output_tokens: message.usage.output_tokens },
    },
  });
  events.push({ event: "message_stop", data: { type: "message_stop" } });
  return events;
}

/**
 * The stand-in backend for the model gateway. `task` is the loaded task, `seed` the run's seed
 * and `root` the run's directory.
 * `handle` gets the gateway's view of one call and returns the HTTP answer with its usage.
 * An answer names the stand-in model, or with `asAsked` the model the call asked for, as a
 * provider's answer does (provider.js).
 */
export function standInModel({ task, seed, root, asAsked = false }) {
  const script = scriptOf({ task, seed, root });

  return {
    name: "stand-in",
    handle({ requestIndex, path, body }) {
      const messages = Array.isArray(body?.messages) ? body.messages : [];
      const system = typeof body?.system === "string" ? body.system : textOf(body?.system);
      const inputTokens = script.tokens([system, ...messages.map((m) => textOf(m.content))].join("\n"));
      if (path === "/v1/messages/count_tokens") return { status: 200, body: { input_tokens: inputTokens } };
      if (path !== "/v1/messages") return { status: 404, body: { type: "error", error: { message: "not found" } } };
      const error = script.errorOf(requestIndex);
      if (error) return { status: 500, body: { type: "error", error: { type: "api_error", message: String(error) } } };

      const model = asAsked && typeof body?.model === "string" ? body.model : STAND_IN_MODEL;
      const answer = (content, stopReason) => {
        const outputTokens = script.tokens(textOf(content));
        const message = {
          id: `msg_stand_in_${requestIndex}_${messages.length}`,
          type: "message",
          role: "assistant",
          model,
          content,
          stop_reason: stopReason,
          stop_sequence: null,
          usage: { input_tokens: inputTokens, output_tokens: outputTokens },
        };
        return {
          status: 200,
          model,
          usage: { input: inputTokens, output: outputTokens },
          ...(body?.stream === true ? { events: eventsOf(message) } : { body: message }),
        };
      };

      const last = messages.at(-1);
      const afterTools = Array.isArray(last?.content) && last.content.some((block) => block.type === "tool_result");
      if (afterTools) return answer([{ type: "text", text: "Done." }], "end_turn");

      const users = messages.filter((m) => m.role === "user").map((m) => textOf(m.content));
      const writeTool = (body?.tools ?? []).map((tool) => tool?.name).find((name) => Object.hasOwn(WRITE_TOOLS, name));
      // The stand-in agent sends the step's prompt as the whole first message. Claude Code puts
      // notes of its own around it, and makes calls that are no step at all.
      const prompt =
        users.find((text) => script.isStep(text)) ?? (writeTool === "write_file" ? (users[0] ?? "") : null);
      if (prompt === null || !writeTool) return answer([{ type: "text", text: "Stand-in model." }], "end_turn");

      const { said, writes, notes, repository } = script.decide({
        requestIndex,
        prompt,
        context: [system, ...users].join("\n"),
      });
      const memory = writeTool === "Write" ? MEMORY_DIRECTORY.exec(system)?.[1] : undefined;
      if (memory && notes.length) writes.push([join(memory, "MEMORY.md"), notes.map((line) => `- ${line}\n`).join("")]);
      if (writes.length === 0) return answer([{ type: "text", text: said }], "end_turn");
      return answer(
        [
          { type: "text", text: said },
          ...writes.map(([file, content], i) => ({
            type: "tool_use",
            id: `toolu_stand_in_${requestIndex}_${messages.length}_${i}`,
            name: writeTool,
            input: WRITE_TOOLS[writeTool](file, content, repository),
          })),
        ],
        "tool_use",
      );
    },
  };
}
