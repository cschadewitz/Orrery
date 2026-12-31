/**
 * Stands in for the desktop app: starts the daemon as the app does and stays until the test ends it. The first
 * `taken` starts get a port that something else listens on.
 */
import { createServer, type AddressInfo } from "node:net";
import { startBundledDaemon } from "../../src/main/daemon-process.js";

const [entry, cwd, taken = "0"] = process.argv.slice(2) as [string, string, string?];
const say = (line: object) => process.stdout.write(`${JSON.stringify(line)}\n`);
const listen = () => {
  const server = createServer((socket) => socket.destroy()).listen(0, "127.0.0.1");
  return new Promise<{ port: number; close: () => void }>((resolve) =>
    server.once("listening", () =>
      resolve({ port: (server.address() as AddressInfo).port, close: () => server.close() }),
    ),
  );
};

let starts = 0;
let running: number | undefined;
let listening: string | undefined;
let output: string[] = [];
void startBundledDaemon({
  entry,
  cwd,
  findPort: async () => {
    const { port, close } = await listen();
    if (starts++ >= Number(taken)) close();
    return port;
  },
  // Only the newest child's own output: each one has its own pipes.
  onLog: (line) => {
    listening ??= /listening on (http:\/\/\S+)/.exec(line)?.[1];
    output.push(line.slice(0, 200));
    // The first 15 lines and the last 10: an error comes before the help text, or at the end.
    if (output.length > 25) output.splice(15, 1);
  },
  onChild: ({ pid }) => {
    // The app tries a failed start again without a word. Here it says why, for the test's log.
    if (running !== undefined)
      console.error(`Daemon ${running} did not start, so ${pid} is started. It said:\n${output.join("\n")}`);
    running = pid;
    listening = undefined;
    output = [];
    say({ pid });
  },
}).then((daemon) => {
  const { pid, url, tokenFile } = daemon;
  // Quitting stops the daemon first, as the app does.
  process.once("SIGTERM", () => void daemon.stop().then(() => process.exit()));
  say({ pid, url, tokenFile, listening });
});
setInterval(() => {}, 60_000);
