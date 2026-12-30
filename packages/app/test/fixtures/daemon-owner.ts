/** Stands in for the desktop app: starts the daemon as the app does and stays until the test ends it. */
import { startBundledDaemon } from "../../src/main/daemon-process.js";

const [entry, cwd] = process.argv.slice(2) as [string, string];
const say = (line: object) => process.stdout.write(`${JSON.stringify(line)}\n`);
void startBundledDaemon({ entry, cwd, onChild: ({ pid }) => say({ pid }) }).then(({ pid, url, tokenFile }) =>
  say({ pid, url, tokenFile }),
);
setInterval(() => {}, 60_000);
