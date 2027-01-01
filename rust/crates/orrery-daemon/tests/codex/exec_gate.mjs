// Orrery's exec gate in front of a real `codex exec-server`, as a process of its own for exec_gate.rs:
// node --import <tsx> exec_gate.mjs <codex> <workspace>. It says on stdout, one JSON value a line,
// where the gate is ({ url, bearerToken }), then each { call } it decides (it allows every one), each
// { record } it makes and each { executor } it starts. It closes the gate when its stdin ends.
import { openCodexExecGate, spawnCodexExecServer } from "../../../../../packages/agents/src/codex-exec-gate.ts";

const [program, cwd] = process.argv.slice(2);
const say = (event) => process.stdout.write(`${JSON.stringify(event)}\n`);

const gate = await openCodexExecGate({
  auth: "bearer",
  decide: async (call) => (say({ call }), { allow: true, basis: "test" }),
  onRecord: (record) => say({ record }),
});
gate.admit(({ budget }) => {
  const executor = spawnCodexExecServer({ program, env: process.env, cwd, budget });
  say({ executor: executor.pid });
  return executor;
});
say({ url: gate.url, bearerToken: gate.bearerToken });
process.stdin.resume().once("end", () => void gate.close().then(() => process.exit()));
