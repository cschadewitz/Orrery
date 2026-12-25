// So many looks at the host of the secrets at once, from several callers, and no more: what is asked past
// the bound is told "busy" and starts none, and nor does a caller who may not ask.
import { MAX_REMOTE_CHECKS } from "@orrery/daemon";
import { open } from "./daemon.mjs";

const sorted = (answers) => answers.map((answer) => JSON.stringify(answer)).sort();

async function busy({ checks, refused }) {
  const { post, hold, issue, close, events, records } = await open("one-secret");
  for (const name of new Set([...checks, ...refused])) if (name) await issue(name);
  const release = hold();
  const check = (as) => post("secrets.check", { id: "key" }, as ?? undefined);
  try {
    const denied = sorted(await Promise.all(refused.map(check)));
    const early = [];
    const all = checks.map((as) => check(as).then((answer) => (early.push(answer), answer)));
    // The ones past the bound are answered while every other one is still waiting for the host.
    while (early.length < checks.length - MAX_REMOTE_CHECKS) await new Promise((resolve) => setTimeout(resolve, 5));
    const told = { denied, early: sorted(early) };
    release();
    told.all = sorted(await Promise.all(all));
    told.read = events.take();
    // One is let in again once there is room.
    told.after = await check(null);
    told.audited = records("secrets.check").sort();
    return told;
  } finally {
    release();
    await close();
  }
}

const mine = (count) => Array.from({ length: count }, () => null);
const cases = {
  "as many as there is room for": { checks: mine(4), refused: [] },
  "two too many, and six who may not": { checks: mine(6), refused: Array.from({ length: 6 }, () => "viewer") },
  "the bound is over all callers": { checks: ["owner", null, "owner", null, "owner", null, "owner"], refused: ["bob"] },
};

export default {
  busy: { run: busy, cases: Object.entries(cases).map(([name, input]) => ({ name, input })) },
};
