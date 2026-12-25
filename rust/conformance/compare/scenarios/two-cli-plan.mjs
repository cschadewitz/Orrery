/** The plan and its claims, changed from the command line while a daemon serves them. */
import { steady } from "../../mixed/hands.mjs";

export const about = "the command line's plan and claims commands beside a daemon";

export async function session({ transcript, start, cli }) {
  steady(transcript);
  const daemon = await start();
  const { call, must } = daemon;
  const { plans } = await must("plans.list", {});
  const planId = plans[0].id;
  const { items } = await must("items.list", { planId });
  const { dependencies } = await must("dependencies.list", { planId });
  const itemId = (slug) => items.find((item) => item.slug === slug).id;

  await cli(["plan", "risk", "token-leak", "--status", "mitigating"]);
  await cli(["plan", "risk", "nothing", "--status", "mitigating"]);
  await cli(["plan", "decide", "session-store", "redis", "--rationale", "Revocation after all."]);
  await cli(["plan", "depend", "docs", "schema"]);
  await cli(["plan", "depend", "schema", "docs"]);
  await cli(["plan", "waive", dependencies[0].id, "--rationale", "Not needed."]);
  await cli(["plan", "satisfy", "nothing"]);
  await call("plan.get", { planId });
  await call("risks.update", { planId, key: "token-leak", status: "accepted" });
  for (const what of ["show", "schedule"]) await cli(["plan", what]);

  await cli(["claims"]);
  await cli(["claims", "release", itemId("schema")]);
  await cli(["claims", "release", itemId("schema"), "--force"]);
  await call("claims.list", {});

  await call("risks.update", { planId, key: "token-leak", status: "open" });
  await call("plan.get", { planId });
  await daemon.stop();
}
