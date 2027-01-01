/** A daemon that only looks, between two that work: it reads what the one wrote, and the next finds all as it was. */
import { clearDeadWriters, patient, steady } from "../../mixed/hands.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "reading a store between two daemons that work with it, as different principals";
export const prepare = gated;

const greet = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };

export async function session({ workspace, transcript, record, start, cli }, storeDir = ".orrery") {
  steady(transcript);
  const issue = async (name, ...options) =>
    JSON.parse(await cli(["auth", "issue", name, "--preset", "client", ...options, "--json"]));
  const alice = await issue("alice", "--runs-scope", "owned");
  const bob = await issue("bob", "--runs-scope", "owned");

  // Alice's run waits at its gate, one with a secret has ended.
  const first = patient(await start());
  const admission = (slug) => ({
    workflowId: "compare",
    vars: { topic: { slug, title: `the ${slug} one` }, word: "nobody-reads-this-5518" },
    sensitiveVars: ["word"],
    idempotencyKey: slug,
  });
  const as = { as: alice.token };
  const vars = { topic: { slug: "hers", title: "the one of Alice" } };
  const { runId: hers } = await first.must("runs.admit", { workflowId: "compare", vars, idempotencyKey: "hers" }, as);
  const waiting = ({ inputs }) => inputs.length > 0;
  const question = await first.until("inputs.list", { runId: hers }, waiting);
  const { runId: ended } = await first.must("runs.admit", admission("ended"));
  const { result } = await first.until("inputs.list", { runId: ended }, waiting);
  await first.call("inputs.answer", { requestId: result.inputs[0].id, optionId: "reject", note: "Not this one." });
  await first.until("runs.get", { runId: ended }, ({ run }) => run.status === "failed");
  await first.stop();

  /** What there is to read, by whoever asks. */
  const read = async ({ call }, options) => {
    await call("runs.list", { limit: 4 }, options);
    for (const runId of [hers, ended]) {
      for (const method of ["runs.get", "runs.events", "runs.recovery", "inputs.list", "artifacts.list"])
        await call(method, { runId }, options);
      // Over the whole store it stops after a second and a half, wherever it is by then.
      await call("search", { query: "one of Alice", runId }, options);
    }
    await call("claims.list", {}, options);
    await call("workflows.list", {}, options);
    await call("workflows.get", { id: "compare" }, options);
  };
  const visitor = patient(await start());
  await visitor.call("hello", greet);
  await read(visitor);
  for (const { token } of [alice, bob]) await read(visitor, { as: token });
  const { artifacts } = await visitor.must("artifacts.list", { runId: hers });
  await visitor.call("artifacts.get", { artifactId: artifacts[0].id });
  // Taken back beside it, a credential is none at once.
  await cli(["auth", "revoke", bob.credential.id]);
  await visitor.call("runs.list", { limit: 1 }, { as: bob.token });
  await visitor.stop("SIGKILL");

  // Whoever comes next goes on with it.
  const last = patient(await start());
  await last.call("inputs.answer", { requestId: question.result.inputs[0].id, optionId: "approve" }, as);
  await last.until("runs.get", { runId: hers }, ({ run }) => run.status === "succeeded");
  await read(last, as);
  await last.stop();
  record("writers that died", clearDeadWriters(workspace, storeDir));
}
