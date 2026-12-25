/** The command line's `peers`: who takes part in a run, what they wrote and to whom it went, and taking it back. */
import { everyFeature } from "../features.mjs";
import { credentialsOf } from "./wire-auth.mjs";
import { commandsOf } from "./wire-cli.mjs";
import { leave, prepare, seated } from "./wire-session.mjs";

export const about = "orrery peers against a daemon: lists, pages, words made harmless, messages taken back";
export const env = everyFeature;
export { prepare };

export async function session({ start, home, cli }) {
  let daemon = await start();
  let { typed } = commandsOf(daemon, cli);
  const { issue } = credentialsOf(daemon, env);
  const eve = await issue("eve", { preset: "operator" });
  const seats = await seated(daemon, home, {});
  const { runId, alice, bob, idOf, tool } = seats;
  // A name is printed with the end of the id it belongs to. The end alone is too short to be known for one.
  const ends = ["alice", "bob"].map((name) => [`${name} ${idOf(name).slice(-6)}`, `${name} (the end of the id)`]);
  const printed = (text) => ends.reduce((all, [end, words]) => all.replaceAll(end, words), text);
  const peers = (args, { as } = {}) =>
    typed(`orrery peers ${args.join(" ")}${as ? " as eve" : ""}`, ["peers", ...args], { as, printed });
  // Letters that would clear a screen, or turn a line around, were they printed as they are.
  const harmful = "first a\u001b[2Jb\u009bc\rd\u0007e\u202ef\u2066g\nsecond\tline";
  const write = async (step, body, more = {}) => {
    const { body: answer } = await tool(step, alice, "peer_send", { to: [idOf("bob")], body, ...more });
    return JSON.parse(answer.result.text).message_id;
  };
  const one = await write("a question", "Which port?\nThe second.", { kind: "question", priority: "high" });
  const two = await write("a harmful one", harmful);
  const three = await write("one more", "Never mind.");

  const run = ["--run", runId];
  for (const args of [
    ["list", runId],
    ["list", runId, "--json"],
    ["list", "run_none"],
    ["messages", runId],
    ["messages", runId, "--participant", idOf("bob"), "--state", "pending", "--limit", "2"],
    ["messages", runId, "--limit", "2", "--cursor", "2"],
    ["show", one, ...run],
    ["show", two, ...run],
    ["show", two, ...run, "--json"],
    ["show", `msg_${"Z".repeat(26)}`, ...run],
    ["cancel", three, ...run, "--json"],
    ["cancel", three, ...run],
  ])
    await peers(args);
  await peers(["list", runId], { as: eve.token });
  await peers(["show", one, ...run], { as: eve.token });

  // What was read cannot be taken back.
  const read = JSON.parse((await tool("bob reads", bob, "inbox_read")).body.result.text);
  const receipt = {
    message_ids: read.messages.map((message) => message.message_id ?? message.messageId),
    receipt: read.receipt,
  };
  await tool("and says so", bob, "inbox_ack", receipt);
  await peers(["cancel", one, ...run]);
  await peers(["messages", runId]);
  await leave(daemon, seats, {});
  await daemon.call("peers.participants.list", { runId });
  await peers(["list", runId]);
  await daemon.stop();

  daemon = await start({ args: ["--read-only"] });
  ({ typed } = commandsOf(daemon, cli));
  await peers(["list", runId]);
  await peers(["cancel", one, ...run]);
  await daemon.stop();
}
