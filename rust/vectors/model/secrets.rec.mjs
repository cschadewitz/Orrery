// Secret references: the forms of a definition, where a value is read and what counts as the same place, the
// static checks of a configuration, and what is taken out of a text.
import {
  EnvSchema,
  HostSpecSchema,
  SecretsConfigSchema,
  canonicalApiDestination,
  hostRealms,
  literalEnv,
  parseOrreryConfig,
  pinnedEnvNames,
  redactSecretValues,
  secretPurpose,
  secretRefs,
  secretSource,
  secretSourceKey,
  sharesPinnedSource,
  validateSecretReferences,
} from "../../../packages/core/src/index.js";

const said = ({ issues }) => issues.map(({ path, message }) => [path, message]);
/** What a schema reads, or what it says against it. */
const readBy = (schema) => (input) => {
  const read = schema.safeParse(input);
  return read.success ? { read: read.data } : { issues: said(read.error) };
};

const API = "https://api.example";
const env = (name, more = {}) => ({ host: "local", provider: "env", name, ...more });
const file = (path, more = {}) => ({ host: "local", provider: "file", path, ...more });

const DEFINITIONS = {
  "an env and a file source": { a: env("GITHUB_TOKEN"), b: { ...file("/etc/orrery/db-password"), host: "build-box" } },
  "a value in the definition": { t: env("X", { value: "hunter2" }) },
  "a relative file path": { t: file("secrets/token") },
  "a file path on an env source": { t: env("X", { path: "/x" }) },
  "a name on a file source": { t: file("/x", { name: "X" }) },
  "an unknown provider": { t: { host: "local", provider: "vault", name: "X" } },
  "no provider": { t: { host: "local", name: "X" } },
  "no host": { t: { provider: "env", name: "X" } },
  "an empty host": { t: { ...env("X"), host: "" } },
  "no name": { t: { host: "local", provider: "env" } },
  "names that are not one": Object.fromEntries(
    ["X Y", "", "1X", "X-Y", "É", "X\n", "X=1", "$X"].map((name, i) => [`t${i}`, env(name)]),
  ),
  "names that are one": Object.fromEntries(["_", "x", "X1", "constructor"].map((name, i) => [`t${i}`, env(name)])),
  "paths that are absolute": Object.fromEntries(
    ["/", "//x", "C:\\orrery\\t", "c:/x", "/a\nb", "/\0"].map((path, i) => [`t${i}`, file(path)]),
  ),
  "paths that are not": Object.fromEntries(
    ["", "~/x", "C:x", "C:", "\\x", "É:\\x", "CC:\\x", " /x", "./x"].map((path, i) => [`t${i}`, file(path)]),
  ),
  "ids that are not one": Object.fromEntries(
    ["my token", "", ".a", "-a", "_a", "é", "a/b", "a\n"].map((id) => [id, env("X")]),
  ),
  "ids that are one": Object.fromEntries(["a", "9", "a.b", "a_b-", "constructor"].map((id) => [id, env("X")])),
  "every other field": { t: env("X", { description: "", destination: "x", purpose: "feedback-source" }) },
  "an empty destination": { t: env("X", { destination: "" }) },
  "a purpose there is not": { t: env("X", { destination: "x", purpose: "agent" }) },
  "null for what may be absent": { t: env("X", { description: null, destination: null, purpose: null }) },
  "wrong types": {
    a: null,
    b: [],
    c: "x",
    d: { host: 1, provider: "env", name: 2 },
    e: { host: 1, provider: "file", path: 2 },
  },
  "not a map": [],
  nothing: null,
  empty: {},
};

const ENVS = {
  "a literal and a reference": { A: "1", B: { secret: "b" }, 2: "two", 1: { secret: "one" } },
  "anything beside the id": { A: { secret: "a", value: "x" } },
  "ids that are not one": { A: { secret: "" }, B: { secret: "a b" }, C: { secret: "__proto__" }, D: { secret: null } },
  "values that are neither": { A: 1, B: null, C: [], D: {}, E: true },
  "odd names": { "": "x", "é =": "", constructor: "x", toString: { secret: "constructor" } },
  "not a map": ["x"],
  empty: {},
};

const DESTINATIONS = [
  "https://API.github.com/",
  "https://ghe.example:443/api/v3//",
  "http://127.0.0.1:8080",
  "https://x.example/a/../b",
  "http://api.github.com",
  "https://u:p@x.example",
  "https://x.example?a=1",
  "not a url",
  API,
  `${API}/`,
  `${API}///`,
  "",
  "/",
  "///",
  "https://",
  "https:///",
  "https:x.example",
  "https:/x.example",
  "https:\\\\x.example\\a",
  " https://x.example ",
  "\thttps://x.exa\nmple/a\n",
  "HTTPS://X.EXAMPLE/A",
  "http://localhost",
  "http://LOCALHOST:80/",
  "http://localhost.",
  "http://sub.localhost",
  "http://[::1]",
  "http://[0:0:0:0:0:0:0:1]:3000/x/",
  "http://[::ffff:127.0.0.1]",
  "http://127.1",
  "http://2130706433",
  "http://0x7f.1",
  "http://127.0.0.2",
  "http://0",
  "https://1.2.3",
  "https://1.2.3.256",
  "https://[::1]:443",
  "https://[fe80::1%25eth0]",
  "https://[1:2]",
  "https://@x.example",
  "https://:@x.example",
  "https://u@x.example",
  "https://:p@x.example",
  "https://x.example?",
  "https://x.example#",
  "https://x.example/?",
  "https://x.example/#/",
  "https://x.example/#a",
  "https://x.example/a?/",
  "https://x.example//a",
  "https://x.example/a//b",
  "https://x.example/a/./b/",
  "https://x.example/a/%2e%2E/b",
  "https://x.example/%2e",
  "https://x.example/..",
  "https://x.example/...",
  "https://x.example/.a",
  "https://x.example/a.",
  "https://x.example/a b",
  "https://x.example/é",
  "https://x.example/%zz",
  "https://x.example/a%2Fb",
  'https://x.example/{a}|"<>`^',
  "https://x.example/a\\b",
  "https://x.example/;a=1:2@3",
  "https://x.example:0443",
  "https://x.example:0",
  "https://x.example:65535",
  "https://x.example:65536",
  "https://x.example:",
  "https://x.example:a",
  "https://x.example:80",
  "http://localhost:443",
  "https://éxample.example",
  "https://xn--xample-9ua.example",
  "https://xn--a.example",
  "https://EXÄMPLE.example",
  "https://faß.example",
  "https://x。example",
  "https://x.example.",
  "https://.example",
  "https://x..example",
  "https://a_b.example",
  "https://a b.example",
  "https://a%20b.example",
  "https://%61.example",
  "https://a<b.example",
  "https://a^b",
  "https://a|b",
  "https://-a-.example",
  "https://xn--",
  "https://\u00ad",
  "https://a\u200db.example",
  "https://１.2.3.4",
  "https://☃.example",
  "ftp://x.example",
  "file:///x",
  "ws://localhost",
  "mailto:x",
  "javascript:1",
  "data:,x",
  "blob:https://x.example/1",
  "//x.example",
  "x.example",
  "https",
  "https:",
  "http:localhost",
  "https://x.example/\0",
  "https://x.example/\u007f",
  "https://x.\0example",
  "https://x.example/\ud83d\ude00",
  `https://${"a".repeat(64)}.example`,
  `https://${"a.".repeat(130)}example`,
];

function* destinations(random) {
  yield* DESTINATIONS;
  const pick = (from) => from[Math.floor(random() * from.length)];
  for (let i = 0; i < 400; i++) {
    const scheme = pick(["https://", "https://", "https://", "http://", "HTTPS://", "https:", "https:/", "http:\\\\"]);
    const user = random() < 0.1 ? pick(["u@", "u:p@", ":@", "@"]) : "";
    const host = pick([
      "x.example",
      "X.Example",
      "localhost",
      "127.0.0.1",
      "[::1]",
      "0x7f.0.0.1",
      "a_b",
      "é.example",
      "%78.example",
      "x.example.",
    ]);
    const port = random() < 0.3 ? pick([":443", ":80", ":8080", ":", ":00443", ":99999"]) : "";
    let path = "";
    for (let n = Math.floor(random() * 5); n > 0; n--)
      path += pick(["/", "/", "/a", "/.", "/..", "/%2e", "/B c", "\\", "/é", "/%41", "/a:b@c"]);
    yield scheme + user + host + port + path + (random() < 0.15 ? pick(["?", "#", "?a", "#a", "?/", " ", "\n/"]) : "");
  }
}

const HOSTS = [
  { id: "local", type: "local" },
  { id: "here", type: "local" },
  { id: "box", type: "ssh", host: "build.example" },
  { id: "constructor", type: "ssh", host: "odd.example" },
];

const PATHS = [
  "/keys/api",
  "/keys/./api",
  "/keys/old/../api",
  "/keys//api/",
  "/KEYS/Api",
  "/../keys/api",
  "/..",
  "/",
  "//",
  "/a/..",
  "/a/../..",
  "/keys\\api",
  "C:\\keys\\api",
  "c:/keys/api",
  "C:\\..\\keys\\api",
  "C:/x/../../keys/api",
  "/É/ß",
  "/é/ß",
  "/İ",
  "/i\u0307",
  "/ΑΣ",
  "/ας",
  "/ασ",
  '/\ud83d\ude00"\n',
  "/K",
  "/k",
];
const IDS = ["a", "b", "token", "9", "10", "constructor", "toString", "valueOf", "hasOwnProperty", "x.y"];

function* catalogs(random) {
  const pick = (from) => from[Math.floor(random() * from.length)];
  const pinned = () => ({
    ...(random() < 0.5 ? { destination: pick([API, API, `${API}/`, "https://API.example", "judge.example"]) } : {}),
    ...(random() < 0.5 ? { purpose: pick(["review-judge", "feedback-source", "feedback-publisher"]) } : {}),
  });
  const catalog = (size) => {
    const secrets = {};
    for (let n = Math.floor(random() * size); n > 0; n--) {
      const from =
        random() < 0.6 ? { provider: "env", name: pick(["A", "a", "B"]) } : { provider: "file", path: pick(PATHS) };
      secrets[pick(IDS)] = {
        host: pick(["local", "local", "here", "box", "gone", "constructor"]),
        ...from,
        ...pinned(),
      };
    }
    return secrets;
  };
  const hosts = () => HOSTS.filter(() => random() < 0.8);
  yield {
    secrets: Object.fromEntries(PATHS.map((path, i) => [`p${i}`, file(path, i % 5 === 0 ? { destination: API } : {})])),
    hosts: HOSTS,
  };
  yield { secrets: {}, hosts: [] };
  for (let i = 0; i < 150; i++) yield { secrets: catalog(6), hosts: hosts() };
}

function* configs(random) {
  const pick = (from) => from[Math.floor(random() * from.length)];
  // An id that no catalog defines is a member of every JavaScript object all the same.
  const inherited = [
    "constructor",
    "toString",
    "valueOf",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "watch",
  ];
  const everyId = Object.fromEntries(inherited.map((secret) => [secret, { secret }]));
  yield {
    name: "ids that every object has",
    input: {
      hosts: HOSTS,
      agents: [{ hostId: "local", env: everyId, mcpServers: [{ env: everyId }] }],
      catalog: { gh: everyId },
    },
  };
  yield {
    name: "ids that every object has, defined",
    input: {
      secrets: Object.fromEntries(inherited.map((id) => [id, env("X")])),
      hosts: HOSTS,
      agents: [{ hostId: "local", env: everyId, mcpServers: [] }],
      catalog: { gh: everyId },
    },
  };
  yield { name: "no secrets", input: { hosts: [], agents: [], catalog: {} } };
  const some = () => {
    const map = {};
    for (let n = Math.floor(random() * 4); n > 0; n--)
      map[pick(["A", "B", "é", "1", "0"])] = random() < 0.2 ? "literal" : { secret: pick([...IDS, "nobody"]) };
    return map;
  };
  for (const { secrets, hosts } of catalogs(random)) {
    const agents = Array.from({ length: Math.floor(random() * 3) }, () => ({
      hostId: pick(["local", "here", "box", "gone"]),
      env: some(),
      mcpServers: Array.from({ length: Math.floor(random() * 3) }, () => ({ env: some() })),
    }));
    yield { input: { secrets, hosts, agents, catalog: random() < 0.6 ? { gh: some(), 1: some() } : undefined } };
  }
}

const base = {
  hosts: [HOSTS[0], { id: "build-box", type: "ssh", host: "build.example" }],
  secrets: {
    "github-token": env("GITHUB_TOKEN"),
    "db-password": { host: "build-box", provider: "file", path: "/etc/orrery/db-password" },
  },
};
const agent = (its, extra = {}) => ({ id: "claude", command: "claude", env: its, ...extra });

const CONFIGS = {
  "a reference": { ...base, agents: [agent({ GITHUB_TOKEN: { secret: "github-token" } })] },
  "anything beside the id": { ...base, agents: [agent({ T: { secret: "github-token", value: "x" } })] },
  "what is not there": {
    ...base,
    secrets: { ...base.secrets, orphan: { host: "gone", provider: "env", name: "X" } },
    agents: [
      agent(
        { A: { secret: "nope" }, B: { secret: "db-password" } },
        { mcpServers: [{ name: "gh", command: "gh-mcp", env: { T: { secret: "db-password" } } }] },
      ),
    ],
    capabilities: { mcpServers: { db: { command: "db-mcp", env: { P: { secret: "missing" } } } } },
  },
  "a reference on the agent's own host, and in a catalog server": {
    ...base,
    agents: [agent({ T: { secret: "db-password" } }, { hostId: "build-box" })],
    capabilities: { mcpServers: { gh: { command: "gh-mcp", env: { T: { secret: "github-token" } } } } },
  },
};

const REDACTIONS = {
  "longest first": {
    value: { message: "token abc123 and abc", nested: [{ abc123: "x" }], n: 5 },
    secrets: ["abc", "abc123", ""],
  },
  "nothing to take out": { value: "same", secrets: [] },
  "only an empty value": { value: ["", "x"], secrets: ["", ""] },
  "every encoding": {
    value: ["s?>~é", "cz8+fsOp", "cz8-fsOp", "YWI=", "YWI", "ab", "Yf8=", "xYWIx"],
    secrets: ["s?>~é", "ab"],
  },
  "one inside its own replacement": { value: "x E y RED ACT", secrets: ["E", "RED", "[REDACTED]"] },
  "the same length, in the order given": { value: "abcabc", secrets: ["bca", "abc", "cab"] },
  "lengths counted as JavaScript does": {
    value: "\ud83d\ude00\ud83d\ude00abc \ud83d\ude00abc",
    secrets: ["abc", "\ud83d\ude00a", "\ud83d\ude00\ud83d\ude00"],
  },
  "one that overlaps itself": { value: "aaaaa", secrets: ["aa"] },
  "line ends and quotes": { value: 'a\r\n"b"\t\0', secrets: ['\n"b"', "\0"] },
  "keys that become one": { value: { abc: 1, x: 2, abcabc: 3, "[REDACTED]": 4, bcd: 5 }, secrets: ["abc", "bcd"] },
  "keys that were numbers": { value: { 7: "a", 12: "b", 123: "c", z: "d" }, secrets: ["12"] },
  "a key before others that are numbers": { value: { 5: "a", 12: "b", 40: { 5: 1, 6: 2 } }, secrets: ["5"] },
  "a key that becomes a number": { value: { z: 1, 5: 2 }, secrets: ["z"] },
  // UTF-8 has no half of a pair, so what a transport carries for one is U+FFFD.
  "half a surrogate pair": { value: ["a\ud83db", "77+9", "77-9"], secrets: ["\ud83d"] },
  "what is not text": { value: [null, true, 1234, -0.5, {}, []], secrets: ["1234", "true", "null"] },
  "a key every object has": { value: { constructor: "abc", ["__proto__"]: "abc" }, secrets: ["abc"] },
};

function* redactions(random) {
  for (const [name, input] of Object.entries(REDACTIONS)) yield { name, input };
  const pick = (from) => from[Math.floor(random() * from.length)];
  const word = (size) =>
    Array.from({ length: Math.floor(random() * size) }, () =>
      pick(["a", "b", "1", "2", "é", "+", "/", "=", "\ud83d\ude00", "E"]),
    ).join("");
  for (let i = 0; i < 200; i++) {
    const secrets = Array.from({ length: 1 + Math.floor(random() * 3) }, () => word(5));
    const text = () => {
      let out = word(3);
      for (let n = Math.floor(random() * 4); n > 0; n--) {
        const secret = pick(secrets);
        const encoded = Buffer.from(secret).toString(pick(["base64", "base64url"]));
        out += pick([secret, encoded]) + word(3);
      }
      return out;
    };
    const keyed = Object.fromEntries(Array.from({ length: Math.floor(random() * 5) }, () => [text(), text()]));
    yield { input: { value: [text(), keyed, { nested: [keyed, 1, text()] }], secrets } };
  }
}

export default {
  definitions: {
    run: (input) => {
      const answer = readBy(SecretsConfigSchema)(input);
      const read = Object.entries(answer.read ?? {});
      return { ...answer, sources: read.map(([id, def]) => [id, secretSource(def), secretPurpose(def) ?? null]) };
    },
    cases: Object.entries(DEFINITIONS).map(([name, input]) => ({ name, input })),
  },
  env: {
    run: (input) => {
      const answer = readBy(EnvSchema)(input);
      if (!answer.read) return answer;
      return {
        ...answer,
        refs: secretRefs(answer.read).map(({ name, ref }) => [name, ref]),
        literal: Object.entries(literalEnv(answer.read)),
      };
    },
    cases: Object.entries(ENVS).map(([name, input]) => ({ name, input })),
  },
  destination: {
    run: (value) => canonicalApiDestination(value) ?? null,
    *cases({ random }) {
      for (const input of destinations(random)) yield { input };
    },
  },
  sources: {
    run: ({ secrets, hosts }) => {
      const realm = hostRealms(hosts);
      return {
        realms: ["local", "here", "box", "gone", "constructor", ""].map(realm),
        pinned: pinnedEnvNames(secrets),
        secrets: Object.entries(secrets).map(([id, def]) => [
          id,
          secretPurpose(def) ?? null,
          secretSourceKey(def),
          secretSourceKey(def, realm),
          sharesPinnedSource(secrets, id),
          sharesPinnedSource(secrets, id, realm),
        ]),
        // One that is not defined shares nothing.
        nobody: ["nobody", "constructor", "toString"].map((id) => sharesPinnedSource(secrets, id)),
      };
    },
    *cases({ random }) {
      for (const input of catalogs(random))
        yield { input: { ...input, hosts: input.hosts.map((host) => HostSpecSchema.parse(host)) } };
    },
  },
  references: {
    run: ({ secrets, hosts, agents, catalog }) =>
      validateSecretReferences({
        secrets,
        hosts,
        agents,
        ...(catalog
          ? {
              capabilities: {
                mcpServers: Object.fromEntries(Object.entries(catalog).map(([id, its]) => [id, { env: its }])),
              },
            }
          : {}),
      }).map(({ path, message }) => `${path}: ${message}`),
    *cases({ random }) {
      for (const { name, input } of configs(random))
        yield { name, input: { ...input, hosts: input.hosts.map((host) => HostSpecSchema.parse(host)) } };
    },
  },
  config: {
    run: (raw) => {
      try {
        const { secrets, agents } = parseOrreryConfig(raw);
        return { secrets, env: agents.map((each) => each.env) };
      } catch (error) {
        return { issues: said(error) };
      }
    },
    cases: Object.entries(CONFIGS).map(([name, input]) => ({ name, input })),
  },
  redact: {
    run: ({ value, secrets }) => redactSecretValues(value, secrets),
    *cases({ random }) {
      yield* redactions(random);
    },
  },
};
