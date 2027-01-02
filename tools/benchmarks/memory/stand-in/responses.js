/**
 * The memory benchmark's stand-in model, as an OpenAI Responses endpoint (#1390): the face Codex
 * talks to. What it decides is in script.js, the same decision the Messages face (model.js)
 * sends; this file is how it is put on the wire for Codex.
 *
 * Codex asks for a stream and writes files by running a command (`exec_command`), so a step's
 * files are written by one shell command. Each file's content travels base64-encoded, which
 * leaves nothing in it for the shell to read as its own. Codex offers that tool in one of two
 * ways, by the model it asks for. An older model is offered `exec_command` itself, in `tools`. A
 * newer one is offered a tool `exec` that runs a script, in an `additional_tools` item of the
 * input, and the script calls `exec_command`. Each is answered in its own way, with the same
 * command.
 *
 * Codex also makes calls that are not a step's work: it asks for a session title, for one. Such
 * a call offers no command tool, or carries no step of the benchmark's workflows, and is
 * answered with a line of text; it never moves the script on.
 */
import { STAND_IN_MODEL, scriptOf } from "./script.js";

const COMMAND_TOOL = "exec_command";
const SCRIPT_TOOL = "exec";

/** Every tool a call offers: in `tools`, in an item of its input, and inside a named group of either. */
function toolsOf(body, input) {
  const flat = (tools) => (Array.isArray(tools) ? tools.flatMap((tool) => [tool, ...flat(tool?.tools)]) : []);
  return [...flat(body?.tools), ...input.flatMap((item) => flat(item?.tools))];
}

/** `text` as one word of a POSIX shell command. */
const quoted = (text) => `'${text.replaceAll("'", `'\\''`)}'`;

/** One shell command that writes every file of `writes`, making the directories they need. */
export function writeCommand(writes) {
  return writes
    .map(([file, content]) => {
      const encoded = Buffer.from(content, "utf8").toString("base64");
      return `mkdir -p -- "$(dirname -- ${quoted(file)})" && printf %s ${quoted(encoded)} | base64 -d > ${quoted(file)}`;
    })
    .join(" && ");
}

const textOf = (item) =>
  (Array.isArray(item?.content) ? item.content : [])
    .map((part) => (typeof part?.text === "string" ? part.text : ""))
    .join("\n");

/** Everything of a call's input that is text: messages, tool calls and what the tools answered. */
function everythingIn(input) {
  return input
    .map((item) => {
      if (item?.type === "message") return textOf(item);
      if (typeof item?.arguments === "string") return item.arguments;
      if (typeof item?.output === "string") return item.output;
      return "";
    })
    .join("\n");
}

/**
 * The stand-in backend for an agent that speaks the Responses API. `task` is the loaded task,
 * `seed` the run's seed and `root` the run's directory.
 */
export function standInResponsesModel({ task, seed, root }) {
  const script = scriptOf({ task, seed, root });
  let answers = 0;

  return {
    name: "stand-in",
    handle({ requestIndex, path, body }) {
      if (path !== "/v1/responses") return { status: 404, body: { error: { message: "not found" } } };
      const error = script.errorOf(requestIndex);
      if (error) return { status: 500, body: { error: { type: "server_error", message: String(error) } } };
      const input = Array.isArray(body?.input) ? body.input : [];
      const instructions = typeof body?.instructions === "string" ? body.instructions : "";
      const inputTokens = script.tokens([instructions, everythingIn(input)].join("\n"));
      const id = `${requestIndex}_${(answers += 1)}`;

      const answer = (item, said) => {
        const outputTokens = script.tokens(said);
        const usage = {
          input_tokens: inputTokens,
          output_tokens: outputTokens,
          total_tokens: inputTokens + outputTokens,
          input_tokens_details: { cached_tokens: 0 },
          output_tokens_details: { reasoning_tokens: 0 },
        };
        const response = { id: `resp_stand_in_${id}`, object: "response", model: STAND_IN_MODEL };
        const events = [
          { type: "response.created", response },
          { type: "response.output_item.done", output_index: 0, item },
          { type: "response.completed", response: { ...response, usage } },
        ];
        if (body?.stream !== true)
          return {
            status: 200,
            model: STAND_IN_MODEL,
            usage: { input: inputTokens, output: outputTokens },
            body: { ...response, status: "completed", output: [item], usage },
          };
        return {
          status: 200,
          model: STAND_IN_MODEL,
          usage: { input: inputTokens, output: outputTokens },
          events: events.map((data) => ({ event: data.type, data })),
        };
      };
      const say = (text) =>
        answer(
          { type: "message", id: `msg_stand_in_${id}`, role: "assistant", content: [{ type: "output_text", text }] },
          text,
        );

      // After its command ran, it ends the turn.
      const last = input.at(-1);
      if (last?.type === "function_call_output" || last?.type === "custom_tool_call_output") return say("Done.");

      const messages = input.filter((item) => item?.type === "message");
      const users = messages.filter((item) => item.role === "user").map(textOf);
      const prompt = users.find((text) => script.isStep(text));
      const offered = toolsOf(body, input);
      const command = offered.some((tool) => tool?.name === COMMAND_TOOL);
      const runsScript = offered.some((tool) => tool?.type === "custom" && tool.name === SCRIPT_TOOL);
      if (prompt === undefined || !(command || runsScript)) return say("Stand-in model.");

      const { said, writes, repository } = script.decide({
        requestIndex,
        prompt,
        // What Codex was told and what the person asked: its instructions, its developer messages
        // (where it puts what it brings into a session) and the user messages.
        context: [instructions, ...messages.map(textOf)].join("\n"),
      });
      if (writes.length === 0) return say(said);
      // Workspace paths are relative to the repository, so that is where the command runs.
      const args = JSON.stringify({ cmd: writeCommand(writes), ...(repository ? { workdir: repository } : {}) });
      if (!command) {
        const source = `text(JSON.stringify(await tools.${COMMAND_TOOL}(${args})));`;
        return answer(
          {
            type: "custom_tool_call",
            id: `ctc_stand_in_${id}`,
            call_id: `call_stand_in_${id}`,
            name: SCRIPT_TOOL,
            input: source,
          },
          `${said}\n${source}`,
        );
      }
      return answer(
        {
          type: "function_call",
          id: `fc_stand_in_${id}`,
          call_id: `call_stand_in_${id}`,
          name: COMMAND_TOOL,
          arguments: args,
        },
        `${said}\n${args}`,
      );
    },
  };
}
