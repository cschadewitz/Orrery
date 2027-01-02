/** `orrery memory`, `orrery ui` and `orrery peers`: the TypeScript command line at a daemon's side, and without one. */
import { appendFileSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { everyFeature } from "../features.mjs";
import { prepare as peers } from "./peers.mjs";

export const about = "the commands about memory, views and agents that write to each other, with a daemon and without";
export const env = everyFeature;

const fixture = (name) =>
  fileURLToPath(new URL(`../../../../packages/protocol/fixtures/agent-ui-v1/${name}.json`, import.meta.url));

export function prepare(workspace, home) {
  peers(workspace, home);
  // A note can be about one repository only when the workspace names it.
  appendFileSync(join(workspace, "orrery.config.yaml"), "\nmemory:\n  repo: git@github.com:Example/Demo.git\n");
}

export async function session({ workspace, start, clis }) {
  const issue = ["auth", "issue", "--json"];
  const client = JSON.parse((await clis([[...issue, "build-bot"]]))[0]).token;
  const viewer = JSON.parse((await clis([[...issue, "phone", "--preset", "viewer"]]))[0]).token;
  const granted = (...permissions) => permissions.flatMap((name) => ["--permission", name]);
  const notes = granted("memory.read", "memory.write");
  const scribe = JSON.parse((await clis([[...issue, "scribe", "--runs-scope", "all", ...notes]]))[0]).token;
  // The owner's own agent: it sees their views, and may only propose.
  const draws = granted("ui.read", "ui.propose");
  const sketcher = JSON.parse((await clis([[...issue, "local-owner", "--runs-scope", "all", ...draws]]))[0]).token;

  /** The commands name an agent by its label and the end of its id. */
  let agents = [];
  const said = (text) =>
    agents.reduce(
      (all, { label, participantId }) => all.replaceAll(` ${participantId.slice(-6)}`, ` of ${label}`),
      text,
    );

  /** One group of commands at `daemon`, as `token` or as the owner: a command alone, or several that only read. */
  const at = (daemon, group, token) => {
    const address = { ORRERY_DAEMON_URL: daemon.url.origin, ...(token && { ORRERY_DAEMON_TOKEN: token }) };
    return {
      does: async (...args) => (await clis([[group, ...args]], address, said))[0],
      reads: (...commands) =>
        clis(
          commands.map((args) => [group, ...args]),
          address,
          said,
        ),
    };
  };
  const idIn = (kind, text) => new RegExp(`${kind}_[0-9A-Za-z-]+`).exec(text)?.[0] ?? "none";

  const daemon = await start();

  // Two agents, and a message that comes too late for the one it is for.
  const peers = at(daemon, "peers");
  const { runId } = await daemon.must("runs.admit", { workflowId: "peers", vars: {}, idempotencyKey: "peers" });
  const listens = ({ participants }) => participants.some((one) => one.presence === "listening");
  await daemon.until("peers.participants.list", { runId }, listens);
  const { result: asked } = await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  await peers.does("messages", runId);
  await daemon.must("inputs.answer", { requestId: asked.inputs[0].id, optionId: "yes" });
  const three = ({ messages }) => messages.length === 3;
  const { result: sent } = await daemon.until("peers.messages.list", { runId }, three, 20_000);
  agents = (await daemon.must("peers.participants.list", { runId })).participants;
  const late = sent.messages.find(({ deliveries }) => deliveries[0].state === "pending").messageId;
  await peers.does("cancel", late, "--run", runId);
  await peers.does("cancel", late, "--run", runId, "--json");
  // The gate's branch was paused. Its parent worked on meanwhile, and goes on by itself (#2599).
  await daemon.until("runs.get", { runId }, ({ run }) => run.status === "succeeded", 20_000);

  const [{ messageId, sender }] = sent.messages;
  const [page] = await peers.reads(
    ["messages", runId, "--limit", "1", "--json"],
    ["list", runId],
    ["list", runId, "--json"],
    ["messages", runId],
  );
  await peers.reads(
    ["messages", runId, "--limit", "1", "--cursor", JSON.parse(page).nextCursor],
    ["messages", runId, "--state", "cancelled", "--json"],
    ["messages", runId, "--participant", sender.participantId],
    ["messages", runId, "--cursor", "x"],
  );
  await peers.reads(
    ["show", messageId, "--run", runId],
    ["show", messageId, "--run", runId, "--json"],
    ["show", "none", "--run", runId],
    ["list", "none"],
  );
  await at(daemon, "peers", client).does("list", runId);
  await at(daemon, "peers", viewer).does("cancel", messageId, "--run", runId);

  // Memory: what the owner keeps, and what another may only propose.
  const memory = at(daemon, "memory");
  await memory.reads(["list"], ["digest"]);
  const tabs = idIn("mem", await memory.does("add", "Tabs, never spaces.", "--kind", "convention"));
  const next = ["supersede", tabs, "Spaces, never tabs.", "--kind", "convention", "--shareable"];
  const spaces = idIn("mem", (await memory.does(...next)).replaceAll(tabs, ""));
  await memory.does("add", "Short answers.", "--kind", "preference", "--mine", "--place", "everywhere", "--json");
  await memory.does("add", "It was asked for.", "--kind", "rationale", "--place", "repo", "--topic", "style");
  await memory.does("add", "Of no kind.", "--kind", "nothing");
  await memory.does("pin", spaces, "--reason", "It matters.");
  await memory.reads(["show", spaces], ["show", tabs], ["show", "none"]);
  await memory.reads(["history", spaces], ["history", tabs], ["history", "none"]);
  await memory.does("unpin", spaces);
  const proposes = at(daemon, "memory", scribe);
  const first = idIn("mem", await proposes.does("add", "Run the tests twice.", "--kind", "lesson"));
  const second = idIn("mem", await proposes.does("add", "Never on a Friday.", "--kind", "lesson"));
  await proposes.does("accept", first);
  await at(daemon, "memory", client).does("list");
  await memory.does("digest");
  await memory.does("accept", first, "Run the tests once more.");
  await memory.does("reject", second);
  await memory.does("undo", first);
  await memory.does("decline-pin", spaces);
  await memory.does("forget", tabs);
  await memory.does("forget", tabs, "--yes");
  await memory.does("forget", tabs, "--yes");
  await memory.reads(["list", "--status", "active,superseded"], ["list", "--json"], ["digest", "--json"]);

  // Views: the owner's, and an agent's next revision of one.
  const ui = at(daemon, "ui");
  await ui.reads(["catalog"], ["validate", fixture("valid/advice-only")], ["list"]);
  await ui.does("save", fixture("invalid/pass-through-link-handler-markup"));
  const view = idIn("view", await ui.does("save", fixture("valid/active-work")));
  await ui.does("save", fixture("valid/minimal"), "--view", view, "--expected", "1", "--note", "Smaller.");
  const agent = at(daemon, "ui", sketcher);
  await agent.does("save", fixture("valid/plan-board"), "--view", view, "--expected", "2");
  await agent.does("delete", view, "--yes");
  await ui.does("save", fixture("valid/plan-board"), "--view", view, "--expected", "1");
  await ui.does("save", fixture("hostile/spoof-bidi-override"));
  await ui.reads(["list"], ["list", "--status", "kept"], ["show", view]);
  await ui.reads(["show", view, "--revision", "3", "--json"], ["show", view, "--revision", "9"]);
  await ui.does("delete", view, "--yes");
  await ui.does("show", view);
  await daemon.stop();

  // What each says of a daemon that only reads, of one without the features, and of none.
  const none = { url: new URL("http://127.0.0.1:1") };
  const each = async (daemon) => {
    await at(daemon, "peers").reads(["list", runId], ["cancel", messageId, "--run", runId]);
    await at(daemon, "memory").reads(["list"], ["pin", spaces]);
    await at(daemon, "ui").reads(["list"], ["save", fixture("valid/minimal")]);
  };
  const reads = await start({ args: ["--read-only"] });
  await each(reads);
  await reads.stop();
  const file = join(workspace, "peers.yaml");
  writeFileSync(file, readFileSync(file, "utf8").replaceAll(/"collaboration": \{.*?\}/gs, '"description": ""'));
  const plain = await start({ env: { ORRERY_INCUBATING: "", ORRERY_EXPERIMENTAL: "" } });
  await each(plain);
  await plain.stop();
  await each(none);
}
