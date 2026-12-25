// `secrets.list` and `secrets.check`: which references of a catalog a principal is shown, and what is found
// out about one on its own host, with every command that a host is asked to run.
//
//   { secrets, hosts, principal, files?, limit?, together?, ids? }
//
// A host is its spec, and `status`: what a probe there answers, in turn, the last one for the rest. "throws"
// is a connection that fails, and a host without a `status` has no way to give an exit status alone. In a path
// `<dir>` is a folder of the case's own, filled with `files` (`null` for a folder, `{ link }` for a link).
import { mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { HostSpecSchema, SecretsConfigSchema, secretSource } from "@orrery/core";
import { secretHostBinding, secretSourceBinding } from "@orrery/agents";
import { SecretGrantSchema, UNRESTRICTED } from "../../../packages/daemon/src/auth/principal.js";
import { SecretsReadModel } from "../../../packages/daemon/src/secrets-model.js";

const LOCAL = { id: "local", type: "local" };
const HERE = { id: "here", type: "local" };
const BOX = { id: "box", type: "ssh", host: "box.example" };
const API = "https://api.example";

const principalOf = ({ permissions = ["secrets.read"], secrets, scope = UNRESTRICTED, device }) => ({
  id: "ci-bot",
  kind: "credential",
  permissions: new Set(permissions),
  scope,
  ...(secrets === undefined ? {} : { secrets: SecretGrantSchema.parse(secrets) }),
  ...(device ? { device: { enrollmentId: "enrollment-1", audience: "mobile" } } : {}),
});

function modelOf({ secrets, hosts, limit }, dir, ran, gate = Promise.resolve()) {
  const catalog = SecretsConfigSchema.parse(
    Object.fromEntries(
      Object.entries(secrets).map(([id, ref]) => [
        id,
        ref.path ? { ...ref, path: ref.path.replace("<dir>", dir) } : ref,
      ]),
    ),
  );
  const known = new Map(
    hosts.map(({ status, ...written }) => {
      const spec = HostSpecSchema.parse(written);
      const answers = [...(status ?? [])];
      const execStatus = async (command, { timeoutMs }) => {
        ran.push([spec.id, command.replaceAll(dir, "<dir>"), timeoutMs]);
        const code = answers.length > 1 ? answers.shift() : answers[0];
        await gate;
        if (code === "throws") throw new Error("connection refused");
        return code;
      };
      return [spec.id, { id: spec.id, spec, ...(status === undefined ? {} : { execStatus }) }];
    }),
  );
  return new SecretsReadModel(
    () => ({ secrets: () => catalog, hasHost: (id) => known.has(id), host: (id) => known.get(id) }),
    ...(limit === undefined ? [] : [limit]),
  );
}

const refusal = ({ code, message, details }) => ({ code, message, details });

const CATALOG = {
  token: { host: "local", provider: "env", name: "ORRERY_T_336", description: "CI token" },
  key: { host: "box", provider: "file", path: "/etc/orrery/key" },
  other: { host: "local", provider: "env", name: "ORRERY_OTHER_336" },
};
const HOSTS = [LOCAL, { ...BOX, status: [0] }];

/** The grant that names a reference exactly as it is bound. */
const granted = (id, ref, hosts) => {
  const host = hosts.find((each) => each.id === ref.host) ?? LOCAL;
  const { status: _, ...spec } = host;
  const pinned = ref.destination !== undefined;
  return {
    secret: id,
    provider: ref.provider,
    host: ref.host,
    binding: secretHostBinding(HostSpecSchema.parse(spec)),
    ...(pinned
      ? { purpose: "review-judge", destination: ref.destination, source: secretSourceBinding(secretSource(ref)) }
      : {}),
  };
};
const grantOf = (id) => granted(id, CATALOG[id], HOSTS);
const moved = secretHostBinding(HostSpecSchema.parse({ ...BOX, host: "old.example" }));

const PINNED = {
  judge: { host: "local", provider: "env", name: "JUDGE_KEY", destination: API },
  named: { host: "local", provider: "env", name: "NAMED_KEY", destination: API, purpose: "review-judge" },
  reads: { host: "local", provider: "env", name: "READS_KEY", destination: API, purpose: "feedback-source" },
  publishes: { host: "local", provider: "env", name: "PUBLISHES_KEY", destination: API, purpose: "feedback-publisher" },
  plain: { host: "local", provider: "env", name: "PLAIN_KEY" },
};
const { purpose: _p, destination: _d, source: _s, ...agentGrant } = granted("judge", PINNED.judge, HOSTS);

const ODD_IDS = [
  "b",
  "a",
  "B",
  "A",
  "10",
  "9",
  "a.b",
  "a-b",
  "a_b",
  "aB",
  "Zeta",
  "z",
  "constructor",
  "toString",
  "0x",
];

function* lists(random) {
  const list = (name, principal, secrets = CATALOG, hosts = HOSTS) => ({ name, input: { secrets, hosts, principal } });
  yield list("everything", { secrets: "*" });
  yield list("everything, with where each is", { secrets: "*", permissions: ["secrets.read", "config.read"] });
  yield list("a narrow grant", { secrets: [grantOf("token"), { ...grantOf("key"), binding: moved }] });
  yield list("a narrow grant with where each is", { secrets: [grantOf("key")], permissions: ["config.read"] });
  yield list("no grant", {});
  yield list("a grant of nothing", { secrets: [] });
  yield list("no permission", { secrets: "*", permissions: [] });
  yield list("a restricted scope", {
    secrets: "*",
    permissions: ["secrets.read", "config.read"],
    scope: { workflows: ["w"], runs: "owned" },
  });
  yield list("a device", { secrets: "*", permissions: ["secrets.read", "config.read"], device: true });
  yield list(
    "ids in the order of a person's language",
    { secrets: "*" },
    Object.fromEntries(ODD_IDS.map((id) => [id, CATALOG.token])),
  );
  yield list("no secrets", { secrets: "*" }, {});
  yield list("a host that is gone", { secrets: "*" }, CATALOG, [LOCAL]);
  yield list("a grant on a host that is gone", { secrets: [grantOf("key"), grantOf("token")] }, CATALOG, [LOCAL]);
  yield list("another local host", { secrets: [grantOf("token")] }, { token: { ...CATALOG.token, host: "here" } }, [
    LOCAL,
    HERE,
  ]);
  yield list(
    "each pinned secret by its own grant",
    { secrets: Object.entries(PINNED).map(([id, ref]) => granted(id, ref, HOSTS)) },
    PINNED,
  );
  yield list("a pinned secret by an agent's grant", { secrets: [agentGrant] }, PINNED);
  const pick = (from) => from[Math.floor(random() * from.length)];
  for (let i = 0; i < 120; i++) {
    const hosts = [LOCAL, ...(random() < 0.5 ? [HERE] : []), ...(random() < 0.8 ? [BOX] : [])];
    const secrets = {};
    for (let n = 1 + Math.floor(random() * 5); n > 0; n--) {
      const pin = random() < 0.5 ? { destination: pick([API, "https://other.example"]) } : {};
      const purpose =
        random() < (pin.destination ? 0.7 : 0.1)
          ? { purpose: pick(["review-judge", "feedback-source", "feedback-publisher"]) }
          : {};
      const from =
        random() < 0.6
          ? { provider: "env", name: pick(["A", "B"]) }
          : { provider: "file", path: pick(["/a", "/b", "C:\\a"]) };
      secrets[pick(ODD_IDS)] = {
        host: pick(["local", "here", "box", "gone"]),
        ...from,
        ...pin,
        ...purpose,
        ...(random() < 0.3 ? { description: pick(["", "é"]) } : {}),
      };
    }
    const grants = [];
    for (const [id, ref] of Object.entries(secrets)) {
      if (random() < 0.2) continue;
      const grant = granted(id, ref, hosts);
      const others = Object.entries(secrets).map(([other, its]) => granted(other, its, hosts));
      const borrowed = pick(["provider", "host", "binding", "destination", "source", "secret"]);
      if (random() < 0.4) grant[borrowed] = pick(others)[borrowed] ?? grant[borrowed];
      if (grant[borrowed] === undefined) delete grant[borrowed];
      // A grant names a destination, a purpose and a source together or none of them.
      if (random() < 0.15 || !(grant.purpose && grant.destination && grant.source))
        for (const key of ["purpose", "destination", "source"]) delete grant[key];
      grants.push(grant);
    }
    const permissions = ["secrets.read", "config.read"].filter(() => random() < 0.7);
    yield { input: { secrets, hosts, principal: { permissions, secrets: random() < 0.1 ? "*" : grants } } };
  }
}

const on = (status) => [LOCAL, { ...BOX, status }];
const everyone = { secrets: "*" };
const remote = { key: CATALOG.key, variable: { host: "box", provider: "env", name: "ORRERY_T_336" } };
const file = (path) => ({ host: "local", provider: "file", path });

const CHECKS = {
  "a local file": {
    secrets: {
      full: file("<dir>/full"),
      empty: file("<dir>/empty"),
      absent: file("<dir>/absent"),
      below: file("<dir>/full/below"),
      folder: file("<dir>/folder"),
      linked: file("<dir>/linked"),
      dangling: file("<dir>/dangling"),
      "folder-link": file("<dir>/folder-link"),
      named: file("<dir>/é 'x'\n"),
      nul: file("<dir>/full\0"),
    },
    files: {
      full: "v",
      empty: "",
      folder: null,
      linked: { link: "full" },
      dangling: { link: "absent" },
      "folder-link": { link: "folder" },
      "é 'x'\n": "v",
    },
    hosts: [LOCAL],
  },
  "a local variable": {
    // `PATH` is set wherever this runs, and nothing says what it holds.
    secrets: {
      set: { host: "local", provider: "env", name: "PATH" },
      unset: { host: "local", provider: "env", name: "ORRERY_NOT_SET_336" },
    },
    hosts: [LOCAL],
  },
  "another local host": { secrets: { set: { host: "here", provider: "env", name: "PATH" } }, hosts: [HERE] },
  "a host that is gone": { secrets: remote, hosts: [LOCAL] },
  "present there": { secrets: remote, hosts: on([0]) },
  "missing there": { secrets: remote, hosts: on([3]) },
  "a probe that was stopped": { secrets: remote, hosts: on([null]) },
  "every other status": { secrets: remote, hosts: on([255, 4]) },
  "1 and 2": { secrets: remote, hosts: on([1, 2]) },
  "a connection that fails": { secrets: remote, hosts: on(["throws", 0]) },
  "a host that cannot answer": { secrets: remote, hosts: on(undefined) },
  "names a shell would read": {
    secrets: Object.fromEntries(
      ["/it's", "/a b;c", "/$HOME`x`", '/"\\', "/é\n", "C:\\keys\\a", "/''"].map((path, i) => [
        `f${i}`,
        { host: "box", provider: "file", path },
      ]),
    ),
    hosts: on([0]),
  },
  "outside the grant": {
    secrets: CATALOG,
    hosts: HOSTS,
    principal: { secrets: [grantOf("token")] },
    ids: ["key", "nope", "", "constructor", "__proto__", "token"],
  },
  "no grant": { secrets: CATALOG, hosts: HOSTS, principal: {}, ids: ["token", "key"] },
  "no permission is the caller's to refuse": {
    secrets: remote,
    hosts: on([0]),
    principal: { secrets: "*", permissions: [] },
  },
  "a judge's secret by a judge's grant": {
    secrets: PINNED,
    hosts: HOSTS,
    principal: { secrets: Object.entries(PINNED).map(([id, ref]) => granted(id, ref, HOSTS)) },
  },
  "more at once than there is room for": {
    secrets: remote,
    hosts: on([0]),
    together: ["key", "variable", "key", "key", "variable", "key"],
  },
  "two at once": { secrets: remote, hosts: on([0]), limit: 2, together: ["key", "key", "key", "variable"] },
  "none at once": { secrets: remote, hosts: on([0]), limit: 0, together: ["key"] },
  "room again after a failure": { secrets: remote, hosts: on(["throws", null, 0]), limit: 1, together: ["key", "key"] },
  "a host with no way to answer takes no room": {
    secrets: remote,
    hosts: on(undefined),
    limit: 1,
    together: ["key", "key"],
  },
};
export default {
  list: {
    run: (input) => {
      const model = modelOf(input, "", []);
      const principal = principalOf(input.principal);
      return {
        ...model.list(principal),
        // What a call is let through on: the permission too.
        sees: [...Object.keys(input.secrets), "nope"].filter((id) => model.sees(principal, id)),
      };
    },
    *cases({ random }) {
      yield* lists(random);
    },
  },
  check: {
    run: async (input) => {
      const dir = await mkdtemp(join(tmpdir(), "orrery-secrets-"));
      try {
        for (const [name, content] of Object.entries(input.files ?? {}))
          if (content === null) await mkdir(join(dir, name));
          else if (typeof content === "string") await writeFile(join(dir, name), content);
          else await symlink(content.link, join(dir, name));
        const ran = [];
        const { promise, resolve } = Promise.withResolvers();
        const model = modelOf(input, dir, ran, input.together ? promise : undefined);
        const principal = principalOf(input.principal ?? everyone);
        const check = (id) => model.check(principal, id).catch((error) => ({ refused: refusal(error) }));
        const started = (input.together ?? []).map(check);
        // Those with room are waiting for their host by now, and the others have been turned away.
        await new Promise((next) => setImmediate(next));
        const probes = ran.length;
        resolve();
        const together = await Promise.all(started);
        const answers = [];
        for (const id of input.ids ?? Object.keys(input.secrets)) answers.push([id, await check(id)]);
        return { ...(input.together ? { together, probes } : {}), answers, ran };
      } finally {
        await rm(dir, { recursive: true, force: true });
      }
    },
    cases: Object.entries(CHECKS).map(([name, input]) => ({ name, input: { principal: everyone, ...input } })),
  },
};
