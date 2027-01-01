/** The scenario's end of `told-agent.mjs`: every agent that is here, and what each is told to do. */
import { createHash } from "node:crypto";
import { rmSync } from "node:fs";
import { createServer } from "node:net";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const AGENT = fileURLToPath(new URL("told-agent.mjs", import.meta.url));
const WAIT_MS = 30_000;

/** A message as a line of its own: `readline` ends one at these two signs as well. */
export const lineOf = (message) =>
  `${JSON.stringify(message).replaceAll("\u2028", "\\u2028").replaceAll("\u2029", "\\u2029")}\n`;

/** Beside the store and not in it. A socket's path may hold about a hundred characters. Windows has pipes by name. */
const socketOf = (workspace) =>
  process.platform === "win32"
    ? `\\\\.\\pipe\\orrery-told-${createHash("sha256").update(workspace).digest("hex").slice(0, 16)}`
    : join(workspace, "../../told.sock");

/** An agent for the configuration. A `deaf` one goes on when Orrery cancels its turn, or tells it to end. */
export const toldAgent = (id, workspace, { deaf = false, ...more } = {}) => ({
  id,
  command: process.execPath,
  args: [AGENT, id, socketOf(workspace), ...(deaf ? ["deaf"] : [])],
  permissions: { default: "allow" },
  ...more,
});

/** Wait for agents. `close` when the scenario is over. */
export async function tellAgents(workspace) {
  const path = socketOf(workspace);
  if (process.platform !== "win32") rmSync(path, { force: true });
  /** By name: `{ socket, said, begun, gone }`, with what an agent said that nobody has taken yet. */
  const agents = new Map();
  let wake = () => {};
  const server = createServer((socket) => {
    let own;
    socket.on("error", () => {});
    socket.on("close", () => {
      if (own) own.gone = true;
      wake();
    });
    createInterface({ input: socket }).on("line", (line) => {
      const { agent, ...said } = JSON.parse(line);
      if (said.here) agents.set(agent, (own = { socket, said: [], begun: false, gone: false }));
      else agents.get(agent).said.push(said);
      wake();
    });
  });
  await new Promise((resolve, reject) => server.once("error", reject).listen(path, resolve));

  /** The first that `find` finds, when it is there. */
  async function until(what, find, timeoutMs = WAIT_MS) {
    const end = Date.now() + timeoutMs;
    for (;;) {
      const found = find();
      if (found !== undefined) return found;
      if (Date.now() > end) throw new Error(`waited in vain for ${what}`);
      await new Promise((resolve) => {
        wake = resolve;
        setTimeout(resolve, 50);
      });
    }
  }
  /** Take the first thing `name` said that `is` it. */
  const take = (name, what, is, timeoutMs) =>
    until(
      `${what} of ${name}`,
      () => {
        const said = agents.get(name)?.said ?? [];
        const at = said.findIndex(is);
        return at < 0 ? undefined : said.splice(at, 1)[0];
      },
      timeoutMs,
    );
  let id = 0;
  const send = (name, message) => {
    agents.get(name).socket.write(lineOf({ id: ++id, ...message }));
    return id;
  };
  return {
    /** Resolves when all of `names` have started, again if they had. None answers Orrery until it is told to `begin`. */
    here(names) {
      const waits = (name) => agents.get(name)?.begun === false;
      return until(names.join(), () => (names.every(waits) ? true : undefined));
    },
    begin(name) {
      agents.get(name).begun = true;
      send(name, { does: "begin" });
    },
    /** Resolves when the process of `name` has ended, which closes its socket. */
    gone: (name) => until(`the end of ${name}`, () => agents.get(name).gone || undefined),
    /** The next prompt that `name` is given. */
    prompt: async (name, timeoutMs) => take(name, "a prompt", ({ prompt }) => prompt, timeoutMs),
    /** Whether `name` has a prompt that nobody took. */
    prompted: (name) => agents.get(name)?.said.some(({ prompt }) => prompt) ?? false,
    /** Have `name` do something and wait until it is done. */
    async tell(name, message) {
      const mine = send(name, message);
      const { id: _, ...answer } = await take(
        name,
        `what ${message.does ?? message.server} gives`,
        (said) => said.id === mine,
      );
      return answer;
    },
    /** Have `name` begin a call and go on: `{ id, answer }`. */
    ask(name, message) {
      const mine = send(name, message);
      const answer = take(name, `what ${message.server} gives`, (said) => said.id === mine).then(
        ({ id: _, ...rest }) => rest,
      );
      answer.catch(() => {});
      return { id: mine, answer };
    },
    close() {
      for (const { socket } of agents.values()) socket.destroy();
      server.close();
    },
  };
}
