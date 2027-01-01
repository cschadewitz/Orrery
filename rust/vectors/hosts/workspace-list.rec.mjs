// What the TypeScript daemon lists of a workspace (#2544): its own look at folders that the Rust test
// makes up, and what it reads from the output of the script that asks git, both for the oracle only;
// and that script.
import { PassThrough } from "node:stream";
import { EventEmitter } from "node:events";
import { workspaceChanges } from "../../../packages/agents/src/workspace-changes.ts";
import { lookAtWorkspaceFiles } from "../../../packages/agents/src/workspace-look.ts";

const base = "0".repeat(40);

/** A child that writes `chunks` one at a time and exits with `code`. */
function saying(chunks, code) {
  const child = Object.assign(new EventEmitter(), {
    stdin: new PassThrough(),
    stdout: new PassThrough({ objectMode: true }),
    stderr: new PassThrough(),
    exitCode: code,
    signalCode: null,
    kill: () => true,
  });
  for (const chunk of chunks) child.stdout.write(Buffer.from(chunk, "base64"));
  child.stdout.once("end", () => setImmediate(() => child.emit("close", code)));
  child.stdout.end();
  return child;
}

export default {
  look: {
    run: async (request) => {
      const answer = await lookAtWorkspaceFiles(request);
      return answer.outcome === "looked" ? { files: answer.files.map((file) => file ?? null) } : answer;
    },
  },
  said: {
    run: async ({ chunks, code, maxBytes }) => {
      const names = [];
      const answer = await workspaceChanges(
        { root: "/ws", rootMayBeLink: true, base, maxBytes },
        (name) => names.push(name ?? null),
        () => saying(chunks, code),
      );
      return { answer, names };
    },
  },
  script: {
    run: async () => {
      let started;
      const start = (script, args) => {
        started = { script, args };
        return saying([], 0);
      };
      await workspaceChanges({ root: "/ws", rootMayBeLink: true, base }, () => {}, start);
      return started;
    },
    cases: [{ name: "the script and what it is started with", input: null }],
  },
};
