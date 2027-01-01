// Which credential a tool hook's call to a catalog server is made with, what is audited of the decision, and
// whether the leave still stands once the credentials have changed.
import { hookServerUseAuthority } from "../../../packages/daemon/src/auth/hook-credential.js";

// Shorter than real digests, which are compared as they are.
const [HERE, MOVED, DEFINED, EDITED] = ["h1:a", "h1:b", "m1:c", "m1:d"];
const EVERY = { workflows: "*", runs: "all" };

const pager = { kind: "mcpServer", id: "pager", host: "local", binding: HERE, definition: DEFINED };
const token = { secret: "token", provider: "env", host: "local", binding: HERE };
const credential = (credentialId, over = {}) => ({
  id: "alice",
  credentialId,
  permissions: ["hooks.trust", "capabilities.use", "secrets.use"],
  scope: EVERY,
  capabilities: [pager],
  secrets: [token],
  ...over,
});
const asked = {
  principalId: "alice",
  hookRef: "daemon/page",
  deliveryId: "hd_1",
  server: "pager",
  hostId: "local",
  hostBinding: HERE,
  definition: DEFINED,
  trustedExecutable: true,
  secrets: [{ secret: "token", provider: "env" }],
};

/** Each change to a use on its own. */
const USES = {
  "another server": { server: "Pager" },
  "a server edited since": { definition: EDITED },
  "another host": { hostId: "box" },
  "the host pointed elsewhere": { hostBinding: MOVED },
  "a program others can change": { trustedExecutable: false },
  "no secret": { secrets: [] },
  "another secret too": { secrets: [...asked.secrets, { secret: "other", provider: "env" }] },
  "the secret from a file": { secrets: [{ secret: "token", provider: "file" }] },
  "the same secret twice": { secrets: [...asked.secrets, ...asked.secrets] },
  "in a run": { runId: "run_1" },
  "another principal's hook": { principalId: "bob" },
  "nobody's hook": { principalId: "" },
  "long names": {
    server: "s".repeat(250),
    hookRef: "é".repeat(250),
    deliveryId: "d".repeat(201),
    runId: "r".repeat(200),
  },
};
/** Each change to the one credential on its own. */
const CREDENTIALS = {
  "without hooks.trust": { permissions: ["capabilities.use", "secrets.use"] },
  "without capabilities.use": { permissions: ["hooks.trust", "secrets.use"] },
  "without secrets.use": { permissions: ["hooks.trust", "capabilities.use"] },
  "without any permission": { permissions: [] },
  "of only some workflows": { scope: { workflows: ["flow"], runs: "all" } },
  "of its own runs": { scope: { workflows: "*", runs: "owned" } },
  "of another principal": { id: "bob" },
  "of a device": { device: { enrollmentId: "enrollment-1", audience: "mobile" } },
  "without the server": { capabilities: [] },
  "without a capability grant": { capabilities: undefined },
  "without the secret": { secrets: [] },
  "without a secret grant": { secrets: undefined },
  "for every server and secret": { capabilities: "*", secrets: "*" },
  "for every server by kind": { capabilities: [{ kind: "mcpServer", any: true }] },
  "for every skill": { capabilities: [{ kind: "skill", any: true }] },
  "for a judge's use of the secret": {
    secrets: [{ ...token, purpose: "review-judge", destination: "https://api.example", source: "s1:e" }],
  },
  "with no id": { credentialId: undefined },
};

function* uses(random) {
  const ask = (name, held, use = {}, later = held) => ({ name, input: { held, use: { ...asked, ...use }, later } });
  const [c1, c2] = [credential("c1"), credential("c2")];
  yield ask("exactly what is granted", [c1]);
  yield ask("no credential", []);
  for (const [name, change] of Object.entries(USES)) yield ask(name, [c1], change);
  for (const [name, change] of Object.entries(USES))
    yield ask(`${name}, for everything`, [credential("c1", { capabilities: "*", secrets: "*" })], change);
  for (const [name, change] of Object.entries(CREDENTIALS)) yield ask(`one ${name}`, [credential("c1", change)]);
  const server = credential("server", { secrets: [] });
  const secret = credential("secret", { capabilities: [] });
  yield ask("two halves", [server, secret]);
  yield ask("two halves, then a whole", [server, secret, c1]);
  // The leave: held to the credential chosen, as it is now.
  yield ask("revoked since", [c1], {}, []);
  yield ask("another would do", [c1, c2], {}, [c2]);
  yield ask("the order changed", [c1, c2], {}, [c2, c1]);
  yield ask("two with no id", [credential(undefined), c2], {}, [c2, credential(undefined)]);
  for (const [name, change] of Object.entries(CREDENTIALS))
    yield ask(`since then ${name}`, [c1, c2], {}, [credential("c1", change), c2]);
  const pick = (from) => from[Math.floor(random() * from.length)];
  const some = (from, chance) => from.filter(() => random() < chance);
  const holder = (id) =>
    credential(id, {
      id: random() < 0.9 ? "alice" : "bob",
      permissions: some(["hooks.trust", "capabilities.use", "secrets.use"], 0.85),
      scope: random() < 0.9 ? EVERY : { workflows: ["w"], runs: "all" },
      capabilities:
        random() < 0.1
          ? "*"
          : some(
              [pager, { ...pager, id: "chat" }, { ...pager, definition: EDITED }, { ...pager, binding: MOVED }],
              0.6,
            ),
      secrets:
        random() < 0.1
          ? "*"
          : some(
              [token, { ...token, secret: "other" }, { ...token, provider: "file" }, { ...token, binding: MOVED }],
              0.6,
            ),
    });
  for (let i = 0; i < 120; i++) {
    const held = some(["c1", "c2", "c3"], 0.7).map(holder);
    const use = {
      server: pick(["pager", "pager", "chat"]),
      hostBinding: random() < 0.85 ? HERE : MOVED,
      definition: random() < 0.85 ? DEFINED : EDITED,
      trustedExecutable: random() < 0.9,
      secrets: some(
        [
          { secret: "token", provider: "env" },
          { secret: "other", provider: "env" },
          { secret: "token", provider: "file" },
        ],
        0.4,
      ),
      ...(random() < 0.5 ? { runId: "run_1" } : {}),
    };
    const later = some(held, 0.8).map((its) => (random() < 0.7 ? its : holder(its.credentialId)));
    yield ask(undefined, held, use, later);
  }
}

const principal = (its) => ({ ...its, kind: "credential", permissions: new Set(its.permissions) });

export default {
  server: {
    run: ({ held, use, later }) => {
      const records = [];
      const read = [];
      let now = held;
      const decide = hookServerUseAuthority({
        principals: (id) => {
          read.push(id);
          return now.map(principal);
        },
        audit: { record: ({ at: _, ...record }) => records.push(record) },
      });
      const decision = decide(use);
      now = later;
      return { granted: decision.granted, still: decision.granted ? decision.still() : null, records, read };
    },
    *cases({ random }) {
      yield* uses(random);
    },
  },
};
