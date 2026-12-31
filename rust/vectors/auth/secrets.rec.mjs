// What a principal's own grant says of a use of a secret: the three questions that the use decision asks of
// each credential of a run's owner, and the grant of a feedback trigger's token.
import {
  FeedbackSecretGrantSchema,
  SecretGrantSchema,
  feedbackGrantCovers,
  grantCovers,
  holds,
  workflowAllowed,
} from "../../../packages/daemon/src/auth/principal.js";

const HERE = `h1:${"a".repeat(32)}`;
const MOVED = `h1:${"b".repeat(32)}`;
const SOURCE = `s1:${"c".repeat(32)}`;
const API = "https://api.example";

const token = { secret: "token", provider: "env", host: "local", binding: HERE };
const judge = { ...token, purpose: "review-judge", destination: API, source: SOURCE };
const asked = { secret: "token", provider: "env", hostId: "local", hostBinding: HERE };
const judged = { ...asked, purpose: "review-judge", destination: API, sourceBinding: SOURCE };
const feed = { ...token, purpose: "feedback-source", destination: API, source: SOURCE };

const PERMISSIONS = ["secrets.use"];
const EVERY = { workflows: "*", runs: "all" };
const OWNED = { workflows: "*", runs: "owned" };

/** Each change to a use on its own: a grant covers none of them. */
const CHANGES = {
  "another secret": { secret: "other" },
  "a secret spelled otherwise": { secret: "Token" },
  "another provider": { provider: "file" },
  "another host": { hostId: "build-box" },
  "the same host pointed elsewhere": { hostBinding: MOVED },
  "a judge's use": { purpose: "review-judge", destination: API, sourceBinding: SOURCE },
  "a destination alone": { destination: API },
  "a source alone": { sourceBinding: SOURCE },
};
const JUDGE_CHANGES = {
  "another destination": { destination: `${API}/` },
  "another source": { sourceBinding: `s1:${"d".repeat(32)}` },
  "an agent's use": { purpose: undefined, destination: undefined, sourceBinding: undefined },
  "no purpose": { purpose: undefined },
};

function* uses(random) {
  const ask = (name, principal, use = asked, workflowId = "w") => ({
    name,
    input: { principal: { permissions: PERMISSIONS, scope: EVERY, ...principal }, use, workflowId },
  });
  yield ask("exactly what is granted", { secrets: [token] });
  yield ask("a judge's, exactly", { secrets: [judge] }, judged);
  yield ask("every one", { secrets: "*" }, { ...judged, secret: "any", hostBinding: "" });
  yield ask("nothing", { secrets: [] });
  yield ask("no grant", {});
  yield ask("one of several", { secrets: [{ ...token, secret: "a" }, judge, token] });
  // Each half of the use is granted, by another entry.
  yield ask("two halves", {
    secrets: [
      { ...token, binding: MOVED },
      { ...token, secret: "other" },
    ],
  });
  for (const [name, change] of Object.entries(CHANGES)) yield ask(name, { secrets: [token] }, { ...asked, ...change });
  for (const [name, change] of Object.entries(JUDGE_CHANGES))
    yield ask(name, { secrets: [judge] }, { ...judged, ...change });
  yield ask("without the permission", { secrets: "*", permissions: ["secrets.read", "runs.read"] });
  yield ask("without any permission", { secrets: "*", permissions: [] });
  yield ask("only its own runs", { secrets: "*", scope: OWNED });
  yield ask("a device", { secrets: "*", device: { enrollmentId: "enrollment-1", audience: "mobile" } });
  for (const workflowId of ["w", "w::n", "w::n::m", "other", "", "W", "w:n"])
    yield ask(
      `only the workflow w, asked for '${workflowId}'`,
      { secrets: "*", scope: { workflows: ["w"], runs: "owned" } },
      asked,
      workflowId,
    );
  const pick = (from) => from[Math.floor(random() * from.length)];
  const grant = () => ({
    secret: pick(["token", "other"]),
    provider: pick(["env", "file"]),
    host: pick(["local", "box"]),
    binding: pick([HERE, MOVED]),
    ...(random() < 0.4 ? { purpose: "review-judge", destination: pick([API, "x"]), source: SOURCE } : {}),
  });
  for (let i = 0; i < 150; i++) {
    const secrets = Array.from({ length: Math.floor(random() * 5) }, grant);
    const {
      host: hostId,
      binding: hostBinding,
      source: sourceBinding,
      ...rest
    } = random() < 0.6 && secrets.length ? pick(secrets) : grant();
    const use = { ...rest, hostId, hostBinding, ...(sourceBinding ? { sourceBinding } : {}) };
    if (random() < 0.2) delete use[pick(["purpose", "destination", "sourceBinding"])];
    yield ask(undefined, { secrets, permissions: random() < 0.8 ? PERMISSIONS : [] }, use, pick(["w", "w::x"]));
  }
}

function* feeds() {
  yield { name: "exactly", input: { grant: [feed], use: feed } };
  yield { name: "nothing", input: { grant: [], use: feed } };
  yield { name: "no grant", input: { use: feed } };
  const others = {
    secret: "other",
    host: "box",
    binding: MOVED,
    purpose: "feedback-publisher",
    destination: "x",
    source: `s1:${"d".repeat(32)}`,
  };
  for (const [field, value] of Object.entries(others))
    yield { name: field, input: { grant: [feed], use: { ...feed, [field]: value } } };
}

export default {
  covers: {
    run: ({ principal, use, workflowId }) => {
      const its = {
        id: "ci-bot",
        kind: "credential",
        ...principal,
        permissions: new Set(principal.permissions),
        ...(principal.secrets === undefined ? {} : { secrets: SecretGrantSchema.parse(principal.secrets) }),
      };
      return [holds(its, "secrets.use"), workflowAllowed(its.scope, workflowId), grantCovers(its.secrets, use)];
    },
    *cases({ random }) {
      yield* uses(random);
    },
  },
  feedback: {
    run: ({ grant, use }) =>
      feedbackGrantCovers(grant && FeedbackSecretGrantSchema.parse(grant), FeedbackSecretGrantSchema.parse([use])[0]),
    *cases() {
      yield* feeds();
    },
  },
};
