/** Who may do what: every method, asked by credentials that differ in rights and scope. */
import { prepare as gated } from "./work.mjs";

export const about = "every method as principals with different rights, and losing them";
export const prepare = gated;

const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
/** Name, then what `orrery auth issue` is given. */
const PRINCIPALS = [
  ["second-owner", "--preset", "owner"],
  ["alice", "--preset", "client", "--runs-scope", "owned"],
  ["bob", "--preset", "client", "--runs-scope", "owned"],
  ["everyones", "--preset", "client", "--runs-scope", "all"],
  ["narrow", "--preset", "client", "--workflow-scope", "compare"],
  ["planner", "--preset", "client", "--plan-scope", "demo"],
  ["watcher", "--preset", "viewer"],
  ["operator", "--preset", "operator"],
  ["reader", "--preset", "client", "--permission", "runs.read"],
  ["late", "--preset", "viewer", "--expires-at", "2027-12-01T00:00:00.000Z"],
];

export async function session({ start, cli }) {
  const tokens = {};
  for (const [name, ...options] of PRINCIPALS) {
    const issued = JSON.parse(await cli(["auth", "issue", name, ...options, "--json"]));
    tokens[name] = { token: issued.token, id: issued.credential.id };
  }
  await cli(["auth", "issue", "nobody", "--preset", "nothing"]);
  const daemon = await start();
  const { methods } = (await daemon.call("hello", HELLO)).result;

  const submit = (as, slug) =>
    daemon.call(
      "runs.start",
      { workflowId: "compare", vars: { topic: { slug, title: slug } } },
      { as: tokens[as].token },
    );
  const own = (await submit("alice", "alices")).result.runId;
  const waiting = (runId) => daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  // One run at a time, so that the order of what is newest does not depend on speed.
  const question = await waiting(own);
  await submit("watcher", "refused");
  await waiting((await submit("narrow", "narrows")).result.runId);
  const { plans } = (await daemon.call("plans.list", {})).result;
  const { runs } = (await daemon.call("runs.list", {})).result;
  const { artifacts } = (await daemon.call("artifacts.list", { runId: runs.at(-1).id })).result;

  for (const [name] of PRINCIPALS) {
    const as = { as: tokens[name].token };
    await daemon.call("hello", HELLO, as);
    // Rights are checked before parameters or after them, and the answer shows which.
    for (const method of methods) if (method !== "agents.detect") await daemon.call(method, {}, as);
    for (const runId of [own, runs.at(-1).id, "run_none"]) {
      await daemon.call("runs.get", { runId }, as);
      await daemon.call("runs.events", { runId, limit: 2 }, as);
      await daemon.call("artifacts.list", { runId }, as);
      await daemon.call("inputs.list", { runId }, as);
    }
    await daemon.call("artifacts.get", { artifactId: artifacts[0]?.id ?? "none" }, as);
    await daemon.call("plan.get", { planId: plans[0].id }, as);
    // Words of the demo's own runs, and all there are: a search goes by run id, and those of new runs are random.
    await daemon.call("search", { query: "login-api", kinds: ["artifact"], limit: 100 }, as);
    await daemon.call("search", { query: "login-api", runId: runs.at(-1).id }, as);
    if (name !== "alice" && name !== "second-owner" && name !== "everyones" && name !== "operator")
      await daemon.call("inputs.answer", { requestId: question.result.inputs[0].id, optionId: "approve" }, as);
  }

  // Losing a credential ends its open connection.
  const socket = await daemon.socket("bob's socket", { headers: { authorization: `Bearer ${tokens.bob.token}` } });
  await socket.request(1, "subscribe", {});
  await socket.request(2, "runs.list", {});
  await cli(["auth", "revoke", tokens.bob.id]);
  await daemon.call("runs.list", {}, { as: tokens.bob.token });
  await socket.wait((message) => message.closed !== undefined, 20_000);
  socket.drain("bob's socket after the credential was revoked");
  await cli(["auth", "rotate", tokens.alice.id, "--json"]);
  await daemon.call("runs.list", {}, { as: tokens.alice.token });
  await cli(["auth", "list"]);
  await daemon.stop();
}
