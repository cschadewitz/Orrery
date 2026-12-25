/**
 * A daemon's stand-in for `claude-sdk-windows-1803.test.ts` and `claude-sdk-launches-1954.test.ts` (which
 * names the directory its launch is recorded in): starts one owned process the way a
 * Claude Agent SDK session does, prints its pid and that of what it started, and waits to be killed.
 */
import { ownedClaudeProcess } from "../src/claude-sdk/process.js";
import { CLAUDE_STARTER_STAND_IN } from "./claude-sdk-starter-stand-in.js";

const proc = ownedClaudeProcess({
  agentId: "claude",
  executable: process.execPath,
  cwd: process.cwd(),
  launchesDir: process.argv[2],
});
const child = proc.spawn({
  command: process.execPath,
  args: ["-e", CLAUDE_STARTER_STAND_IN],
  env: { ...process.env },
  signal: new AbortController().signal,
});
child.stdout.once("data", (d: Buffer) => {
  process.stdout.write(`${JSON.stringify({ claude: proc.pid, started: Number(d.toString()) })}\n`);
});
setInterval(() => undefined, 1000);
