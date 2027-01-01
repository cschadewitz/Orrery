/**
 * Stands in for claude (`node -e`): starts a child of its own, prints its pid, and ignores its
 * input's end. The child is detached, so only a stop that reaches past claude itself ends it. An
 * attached one would prove nothing on Windows: Node ends its attached children when it is killed.
 */
export const CLAUDE_STARTER_STAND_IN =
  `const c = require("node:child_process").spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], ` +
  `{ stdio: "ignore", detached: true, windowsHide: true });` +
  `console.log(c.pid); setInterval(() => {}, 1000);`;
