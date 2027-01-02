// The configuration model over real files. `scripts` are those of packages/daemon/test/config-methods,
// config-generation, config-references, config-collection-model, config-capabilities-335,
// effective-judged-rules-701, save-judged-rule-701 and the model's half of security-configuration-boundary,
// and more between them (config-workspace.mjs plays them).
import { play } from "./config-workspace.mjs";

const CONFIG = "orrery.config.yaml";
const SIDECAR = "orrery.permissions.json";
/** With a setting of the judge that the schema leaves open. */
const limited = (value) =>
  `${ONE_AGENT}review: { plainRules: { enabled: true, judge: { limits: { maxCallsPerDay: ${value} } } } }\n`;
const COMMENTED = `version: 1
storeDir: .orrery

# Keep me: a patch write that eats this comment is the bug this file exists for.
hosts:
  - { id: local, type: local }
  - { id: build, type: ssh, host: build.example }

agents:
  - id: claude
    command: claude-code
    permissions:
      default: ask
      rules:
        - match: { kind: execute, titlePattern: "^npm test$" }
          decision: allow
  # No permissions block at all: everything it gets is the #140 default layer.
  - id: codex
    command: codex
`;
const ONE_AGENT = `version: 1
agents:
  - id: claude
    command: claude-code
    permissions:
      default: ask
`;
const EMPTY_SIDECAR = `{ "version": 1, "agents": {} }\n`;

/** Each list holds the one before it nine times. */
const LAUGHS = `a: &a [x, x, x, x, x, x, x, x, x]
${["b", "c", "d", "e", "f", "g", "h"].map((name, index) => `${name}: &${name} [${Array(9).fill(`*${"abcdefg"[index]}`).join(", ")}]`).join("\n")}
`;

const files = (config, sidecar) => ({
  ...(config === undefined ? {} : { [CONFIG]: config }),
  ...(sidecar === undefined ? {} : { [SIDECAR]: typeof sidecar === "string" ? sidecar : JSON.stringify(sidecar) }),
});
const saved = (rules, version = 1, agent = "claude") => ({ version, agents: { [agent]: { rules } } });

const call = (name, params, rest = {}) => ({ call: name, ...(params ? { params } : {}), ...rest });
const get = (rest) => call("get", undefined, rest);
const read = (document = "config") => call("read", { document });
const set = (change, rest) => call("set", { document: "config", expectedRevision: "<now.config>", ...change }, rest);
const setSidecar = (change, rest) =>
  call(
    "set",
    {
      document: "permissions",
      expectedRevision: "<now.permissions>",
      ...change,
      ...(change.text !== undefined && typeof change.text !== "string" ? { text: JSON.stringify(change.text) } : {}),
    },
    rest,
  );
const patch = (...entries) => ({
  patch: entries.map(([path, ...value]) => (value.length ? { path, value: value[0] } : { path })),
});
const preview = { validateOnly: true };
const JUDGED = { match: { kind: "read", scope: "workspace" }, judge: { criterion: "Reading the docs." } };
const TYPED = { match: { kind: "read", path: "README.md" }, decision: "allow" };
const RULE = {
  agentId: "claude",
  match: { kind: "read", scope: "workspace" },
  criterion: "Reading source, tests and docs, but never .env files.",
};
const save = (params, rest) => call("saveJudgedRule", { ...RULE, ...params }, rest);

const reading = [
  {
    name: "both documents, and what a client that wants no flat schema gets",
    input: {
      files: files(COMMENTED, EMPTY_SIDECAR),
      steps: [
        call("about"),
        get(),
        call("get", { flatSchema: false }),
        call("get", { flatSchema: false }, { checks: [] }),
      ],
    },
  },
  {
    name: "neither document",
    input: {
      steps: [call("about"), get(), read(), read("permissions"), set({ ...patch(["storeDir", ".orrery"]) }), get()],
    },
  },
  {
    name: "documents that are elsewhere",
    input: {
      files: { "etc/other.yaml": ONE_AGENT, "etc/rules.json": JSON.stringify(saved([TYPED])) },
      paths: { configFile: "<dir>/etc/other.yaml", permissionsFile: "<dir>/etc/rules.json" },
      steps: [call("about"), get(), set({ text: `${ONE_AGENT}# more\n` }), setSidecar({ text: saved([]) }), save({})],
    },
  },
  {
    name: "folders that are made for the first write",
    input: {
      paths: { configFile: "<dir>/new/deep/other.yaml", permissionsFile: "<dir>/also/new/rules.json" },
      steps: [get(), set({ text: ONE_AGENT }), setSidecar({ text: saved([TYPED]) })],
    },
  },
  {
    name: "the sidecar from before the rename",
    input: {
      files: { [CONFIG]: ONE_AGENT, "orca.permissions.json": JSON.stringify(saved([TYPED])) },
      steps: [call("about"), get(), setSidecar({ text: saved([JUDGED], 4) }), save({})],
    },
  },
  {
    name: "a sidecar under both names",
    input: {
      files: { ...files(ONE_AGENT, saved([])), "orca.permissions.json": JSON.stringify(saved([TYPED])) },
      steps: [call("about"), get()],
    },
  },
  {
    name: "documents that do not parse",
    input: {
      files: files("agents: [unclosed\nstoreDir: x\n", "{ not json"),
      steps: [
        get(),
        { files: files("hosts: 3\nagents: {}\n", "[]") },
        get(),
        { files: files("# only a comment\n", "") },
        get(),
        { files: files("", "  \n") },
        get(),
        { files: files("null", "null") },
        get(),
        { files: files("just text", '"text"') },
        get(),
        { files: files("- a\n- list\n", "3") },
        get(),
      ],
    },
  },
  {
    name: "a short text of very many values",
    input: {
      files: files(LAUGHS),
      steps: [
        get(),
        set({ text: `${LAUGHS}# more\n`, ...preview }),
        set({ ...patch(["storeDir", "x"]) }),
        set({ text: "" }),
      ],
    },
  },
  {
    name: "bytes that are no text, and a mark before the text",
    input: {
      files: { [CONFIG]: { hex: "73746f72654469723a2061ff62e2820a" }, [SIDECAR]: { hex: "efbbbf7b7d" } },
      steps: [
        get(),
        set({ ...patch(["storeDir", "é"]) }),
        setSidecar(patch(["version", 1])),
        { files: { [CONFIG]: "\ufeffstoreDir: here\n", [SIDECAR]: "{}" } },
        get(),
        set({ ...patch(["storeDir", "there"]) }),
      ],
    },
  },
  {
    name: "a folder and a broken link where a document should be",
    input: {
      files: { [CONFIG]: { folder: true } },
      steps: [
        get(),
        read(),
        call("announce", { document: "config" }),
        set({ text: "roles: {}\n" }),
        save({}),
        call("set", { document: "permissions", expectedRevision: "", text: "{}" }),
        { files: { [CONFIG]: null } },
        { files: { [CONFIG]: { link: "<dir>/nowhere.yaml" } } },
        get(),
        set({ text: "roles: {}\n" }),
        { files: { [SIDECAR]: null } },
        { files: { [SIDECAR]: { folder: true } } },
        get(),
        setSidecar({ text: "{}" }),
        save({}),
      ],
    },
  },
  {
    name: "a document behind a link is replaced, and its target kept",
    input: {
      files: { "real.yaml": ONE_AGENT, [CONFIG]: { link: "<dir>/real.yaml" } },
      steps: [get(), set({ ...patch(["storeDir", ".store"]) })],
    },
  },
  {
    name: "a file only its owner may read is written as any other",
    input: {
      files: { [CONFIG]: { private: ONE_AGENT }, [SIDECAR]: { private: EMPTY_SIDECAR } },
      steps: [set({ text: "roles: {}\n" }), setSidecar({ text: saved([TYPED]) })],
    },
  },
  {
    name: "the reader's authority is asked before the first file and after the last",
    input: {
      files: files(COMMENTED, EMPTY_SIDECAR),
      steps: [
        get({ on: { "authorize:1": { refuse: "not permitted" } } }),
        get({ on: { "authorize:2": { refuse: "revoked meanwhile" } } }),
        get({ on: { "authorize:1": { files: files("roles: {}\n", saved([TYPED], 1, "worker")) } } }),
        get({ on: { "authorize:2": { files: files("hosts: 1\n") } } }),
      ],
    },
  },
];

const effective = [
  {
    name: "the sidecar's rules come after the configured ones",
    input: {
      files: files(
        COMMENTED,
        saved([
          {
            match: { kind: "edit", pathPrefix: "src" },
            decision: "allow",
            addedAt: "2025-09-20T10:00:00.000Z",
            grantedFor: "Edit src/index.ts",
          },
        ]),
      ),
      steps: [get()],
    },
  },
  {
    name: "a wildcard allow is left out, and a wildcard deny is not",
    input: {
      files: files(
        COMMENTED,
        saved(
          [
            { match: {}, decision: "allow", grantedFor: "planted" },
            { match: { kind: "edit", path: "src/a.ts" }, decision: "deny", grantedFor: "Edit src/a.ts" },
            { match: {}, decision: "deny", addedAt: "2025-09-20T10:00:00.000Z" },
            { match: { titlePattern: ".*" }, decision: "allow", grantedFor: "wide" },
            { match: { kind: "read" }, decision: "ask", grantedFor: "" },
          ],
          1,
          "codex",
        ),
      ),
      steps: [get()],
    },
  },
  {
    name: "an expired rule is left out, and a live one's end is told",
    input: {
      files: files(
        COMMENTED,
        saved(
          [
            { match: { kind: "edit", path: "src/old.ts" }, decision: "allow", expiresAt: "2000-01-01T00:00:00.000Z" },
            { match: { kind: "edit", path: "src/a.ts" }, decision: "deny", expiresAt: "2999-01-01T00:00:00.000Z" },
            // The steps are a second apart: this one ends between the first and the third.
            { match: { kind: "edit", path: "src/b.ts" }, decision: "allow", expiresAt: "2026-01-02T03:04:07.006Z" },
          ],
          3,
          "codex",
        ),
      ),
      steps: [get(), get(), get()],
    },
  },
  {
    name: "judged rules are listed apart from the typed ones",
    input: {
      files: files(
        `version: 1
agents:
  - id: claude
    command: claude-code
    permissions:
      default: ask
      rules:
        - match: { kind: edit }
          decision: deny
        - match: { kind: search, scope: workspace }
          judge: { criterion: "Searching the repository for code and docs." }
        - mcp: { server: notes, tool: search, arguments: [query] }
          match: {}
          judge: { criterion: "Searching notes." }
        - network: {}
          match: {}
          judge: { criterion: "Any host." }
        - network: { hosts: [build.example] }
          match: {}
          judge: { criterion: "The build host." }
        - advice: plan
          match: {}
          judge: { criterion: "A small plan." }
        - match: { kind: fetch }
          decision: ask
  - id: codex
    command: codex
`,
        saved(
          [
            { match: { kind: "read", path: "README.md" }, decision: "allow", addedAt: "2025-11-01T00:00:00.000Z" },
            {
              match: { kind: "read", pathPrefix: "docs" },
              judge: { criterion: "Reading the docs." },
              addedAt: "2025-11-20T00:00:00.000Z",
              expiresAt: "2026-12-20T00:00:00.000Z",
            },
            {
              match: { kind: "read", pathPrefix: "old" },
              judge: { criterion: "Reading old notes." },
              expiresAt: "2025-11-01T00:00:00.000Z",
            },
            { match: { kind: "search" }, judge: { criterion: "Searching." } },
          ],
          4,
        ),
      ),
      steps: [get()],
    },
  },
  {
    name: "agents called by numbers, by the names of JavaScript's own, and nothing in common with the sidecar's",
    input: {
      files: files(
        `agents:
  - { id: zeta, command: a }
  - { id: "10", command: a }
  - { id: "2", command: a, permissions: { default: deny } }
  - { id: constructor, command: a }
  - { id: "01", command: a }
  - { id: "a b.c[0]", command: a }
`,
        { version: 1, agents: { 2: { rules: [TYPED] }, constructor: { rules: [TYPED] }, nobody: { rules: [TYPED] } } },
      ),
      steps: [get(), set({ ...preview, ...patch(["storeDir", "x"]) })],
    },
  },
  {
    name: "two agents of one name",
    input: {
      files: files(
        "agents:\n  - { id: twin, command: a }\n  - { id: twin, command: b, permissions: { default: deny } }\n",
      ),
      steps: [get(), set({ ...preview, ...patch(["storeDir", "x"]) }), set(patch(["storeDir", "x"]))],
    },
  },
  {
    name: "the sets of capabilities",
    input: {
      files: files(
        [
          "capabilities:",
          "  mcpServers:",
          "    github: { command: /usr/bin/github-mcp, args: [SYNTHETIC_ARG], env: { TOKEN: SYNTHETIC_LITERAL } }",
          "  skills:",
          "    review: { path: /srv/skills/SYNTHETIC_SKILL_PATH }",
          "  workspace:",
          "    mcpServers:",
          "      enable:",
          "        - github",
          "agents:",
          "  - id: builder",
          "    command: example",
          "    mcpServers: [{ name: notes, command: /usr/bin/notes-mcp }]",
          "    capabilities: { skills: { enable: [review] } }",
          "",
        ].join("\n"),
      ),
      steps: [
        get(),
        set({
          ...preview,
          edits: [
            { kind: "remove", path: ["capabilities", "workspace", "mcpServers", "enable"] },
            { kind: "set", path: ["capabilities", "workspace", "mcpServers", "disable"], value: ["github"] },
          ],
        }),
        set({ ...preview, text: "agents: nope\n" }),
        set({ ...preview, text: "" }),
        setSidecar({ ...preview, text: "{}" }),
      ],
    },
  },
];

const writing = [
  {
    name: "a whole text, stored as it was sent",
    input: {
      files: files(COMMENTED),
      steps: [
        { listen: "app" },
        set({ text: "version: 1\nstoreDir: .store\n" }),
        get(),
        set({ text: "storeDir:   'spaced'   # as sent\r\n" }),
        set({ text: "" }),
        set({ text: "# nothing but this" }),
        set({ text: '{"storeDir": "json"}' }),
        set({ text: "storeDir: ünï—🌊\n" }),
      ],
    },
  },
  {
    name: "a patch keeps the comments, and the style of what it changes",
    input: {
      files: files(`${COMMENTED}templates: ["templates/*.md"] # where they are
program:
  workflow: "quoted" # double
  itemWorkflow: 'single' # one
limits:
  maxAgentSessions: 0x10 # hex
`),
      steps: [
        set(patch(["hosts[1].host", "build2.example"])),
        set(patch(["storeDir"])),
        set(patch(["storeDir", ".again"], ["hosts.0.id", "local"])),
        set(patch(["program.workflow", "other"], ["program.itemWorkflow", "it's"], ["limits.maxAgentSessions", 12])),
        set(patch(["templates[1]", "more/*.md"], ["templates.0"])),
        set(patch(["agents[1].name", 'Codex: the "second"'], ["agents[1].turnTimeoutMs", 1000])),
        set(patch(["agents[0].permissions.rules[0].decision", "deny"], ["agents[0].permissions.rules[1]", TYPED])),
        set(patch(["roles", { builder: "codex", reviewer: "claude" }], ["roles.reviewer"])),
        set(patch(["agents[1].env", {}], ["agents[1].env.A", "x\ny"], ["agents[1].env.B", " padded "])),
        set(patch(["hosts[1]"])),
        set(patch()),
      ],
    },
  },
  {
    name: "a patch of a document with nothing in it",
    input: {
      steps: [
        set({ ...preview, ...patch() }),
        set({
          ...preview,
          ...patch(["agents[1].id", "second"], ["agents[0].id", "first"], ["agents[0].roles[2]", "x"]),
        }),
        set({ ...preview, ...patch(["storeDir"], ["roles.builder", "a"], ["roles.builder"]) }),
        set({ ...preview, ...patch(["roles", "text"], ["roles.a", "b"], ["roles.a.c", 1]) }),
        set({ ...preview, ...patch(["templates", ["a", "b"]], ["templates[0]"], ["templates.name", "c"]) }),
        set({ ...preview, ...patch(["roles.10", "a"], ["roles.2", "b"], ["roles.x", "c"], ["roles.01", "d"]) }),
        { files: files(" \n\t\n") },
        set({ ...preview, ...patch(["storeDir", "x"]) }),
        { files: files("# a comment that a patch keeps\n") },
        set({ ...preview, ...patch(["storeDir", "x"], ["hosts[0]", { id: "local", type: "local" }]) }),
        set({ ...preview, ...patch(["storeDir"]) }),
        { files: files("null # the value\n") },
        set({ ...preview, ...patch(["storeDir", "x"]) }),
        { files: files("\n") },
        ...[
          [["__proto__.x", 1]],
          [["roles.prototype"]],
          [["hosts[1]", "x"]],
          [["hosts[0].roles[1]", "x"]],
          [["hosts[1]"]],
          [
            ["hosts[0]", "x"],
            ["hosts.length", 0],
          ],
          [["hosts[0]", "x"], ["hosts.length"]],
          [["hosts[0].id", "a"], ["hosts[1].id", "b"], ["hosts[0].id", "c"], ["hosts[1]"]],
        ].map((entries) => set({ ...preview, ...patch(...entries) })),
        { files: files("{}\n") },
        set({ ...preview, ...patch(["storeDir", "x"], ["roles.a.b", null]) }),
      ],
    },
  },
  {
    name: "patches that do not fit the document",
    input: {
      files: files(
        "storeDir: here # a comment\nroles: { a: b }\nhosts:\n  - { id: local, type: local }\nworkflows: &w [a]\ntemplates: *w\n",
      ),
      steps: [
        ...[
          [["", 1]],
          [[".", 1]],
          [["[x]", 1]],
          [["storeDir.deep", 1]],
          [["storeDir.deep.er", 1]],
          [["storeDir.deep"]],
          [["hosts.name", 1]],
          [["hosts.name"]],
          [["hosts.name.x"]],
          [["hosts[7]", { id: "far", type: "local" }]],
          [["hosts[0].id"]],
          [["nobody.at.home"]],
          [["__proto__.x", 1]],
          [["__proto__"]],
          [["roles.__proto__", "x"]],
          [["roles.constructor", "x"]],
          [["[prototype].x", 1]],
          [["hosts[2].id", "after a gap"]],
          [["hosts[1].roles[1]", "x"]],
          [["hosts[4294967294].x", 1]],
          [["hosts[1000000000000000000000].x", 1]],
          [["hosts[7].id"]],
          [["hosts[0].id[1]", "x"]],
          [["roles.length", "x"]],
          [["roles[1].x[1]", "x"]],
          [["made[1]", "x"]],
          [["made[0][0].at[3]", "x"]],
          [
            ["made[0][0].at[0]", "x"],
            ["made[0][0].at[2]", "x"],
          ],
          [["templates[1]", "x"]],
          [["templates", ["x"]]],
          [["workflows", ["x"]]],
          [["roles.99999999999", "x"]],
          [
            ["roles[0]", "x"],
            ["roles.0", "y"],
          ],
          [["version", null]],
        ].map((entries) => set({ ...preview, ...patch(...entries) })),
        { files: files("a scalar\n") },
        set({ ...preview, ...patch(["storeDir", "x"]) }),
        set({ ...preview, ...patch(["storeDir"]) }),
        { files: files("a: [1\n") },
        set({ ...preview, ...patch(["storeDir", "x"]) }),
        set({ ...preview, edits: [{ kind: "set", path: ["storeDir"], value: "x" }] }),
        { files: files("a: 1\n---\nb: 2\n") },
        set({ ...preview, ...patch(["storeDir", "x"]) }),
      ],
    },
  },
  {
    name: "an invalid document is refused, and told of when only asked",
    input: {
      files: files(COMMENTED),
      steps: [
        { listen: "app" },
        set(patch(["hosts[1].type", "carrier-pigeon"])),
        set({ ...preview, ...patch(["hosts[1].type", "carrier-pigeon"]) }),
        set({ text: "agents: [\n" }),
        set({ ...preview, text: "agents: [\n" }),
        set({ text: "agents: 3\nstoreDir: []\nhosts: [{ id: x }]\n" }),
        set({ text: "a: 1\na: 2\n" }),
        set({ text: "a: 1\n---\nb: 2\n" }),
        set({ ...preview, text: "- a\n" }),
        set({ ...preview, text: "a: *nobody\n" }),
        set({ ...preview, text: "\tstoreDir: x\n" }),
        set({ ...preview, text: "a: !!binary aGk=\nversion: .nan\nstoreDir: 2026-01-01\n" }),
        set({ ...preview, text: "version: !!set { a, b }\nstoreDir: !!timestamp 2026-01-01\nroles: [.inf]\n" }),
        set({ text: "at: !!timestamp 2026-01-01\nof: [!!binary aGk=, !!omap [a: 1], -.inf]\n" }),
        read(),
        get(),
        set({ ...preview, text: "a: [" }),
      ],
    },
  },
  {
    name: "references inside the candidate",
    input: {
      files: files(ONE_AGENT),
      steps: [
        set({ text: "hosts:\n  - { id: local, type: local }\n  - { id: local, type: local }\n" }),
        set({
          text: "hosts: [{ id: local, type: local }]\nagents:\n  - { id: builder, command: example, hostId: removed, defaultModel: missing, models: [] }\nroles: { reviewer: removed-agent }\n",
        }),
        set({
          ...preview,
          text: "hosts: []\nagents: [{ id: a, command: x }, { id: a, command: y }]\nroles: { 2: b, 1: c }\n",
        }),
        set({ ...preview, text: "hosts: [{ id: other, type: local }]\n" }),
        set({ ...preview, text: "workspace: { provider: git, hostId: elsewhere }\n" }),
      ],
    },
  },
  {
    name: "a model that only a session knows, by each way of writing",
    input: {
      files: files("agents:\n  - id: builder\n    command: example\n"),
      steps: [
        { text: "agents:\n  - id: builder\n    command: example\n    defaultModel: session-model\n" },
        patch(["agents[0].defaultModel", "session-model"]),
        { edits: [{ kind: "set", path: ["agents", 0, "defaultModel"], value: "session-model" }] },
      ].flatMap((change) => [
        { files: files("agents:\n  - id: builder\n    command: example\n") },
        set({ ...preview, ...change }),
        set(change),
      ]),
    },
  },
  {
    name: "moves and additions at the end of a file",
    input: {
      steps: ["", " # retained EOF comment"].flatMap((comment) => [
        { files: files(`workflows:\n  - a\n  - b${comment}`) },
        set({ ...preview, edits: [{ kind: "move", path: ["workflows"], from: 1, to: 0 }] }),
        set({ edits: [{ kind: "move", path: ["workflows"], from: 1, to: 0 }] }),
        set({ edits: [{ kind: "insert", path: ["workflows"], index: 2, value: "c" }] }),
      ]),
    },
  },
  {
    name: "the last record of a mapping is removed",
    input: {
      files: files("roles: # collection\n  # lead\n  builder: a\n# sibling\nstoreDir: custom\n"),
      steps: [
        set({ ...preview, edits: [{ kind: "remove", path: ["roles", "builder"] }] }),
        set({ edits: [{ kind: "remove", path: ["roles", "builder"] }] }),
      ],
    },
  },
  {
    name: "structured edits that are refused",
    input: {
      files: files("roles: &r { a: b }\nworkflows: [a, b]\nhosts:\n  - { id: local, type: local }\n"),
      steps: [
        set({ edits: [{ kind: "move", path: ["workflows"], from: 0, to: 1 }] }),
        set({ ...preview, edits: [{ kind: "set", path: ["hosts"], value: [] }] }),
        set({ edits: [{ kind: "remove", path: ["hosts", 3] }] }),
        // What the edits are fine with, the schema may not be.
        set({ edits: [{ kind: "set", path: ["hosts", 0, "type"], value: "pigeon" }] }),
        set({ ...preview, edits: [] }),
        set({ edits: [] }),
      ],
    },
  },
  {
    name: "params that say too much, too little, or nothing",
    input: {
      files: files("storeDir: x\n"),
      steps: [
        call("set", {}),
        set({}),
        set({ text: "a: 1", patch: [] }),
        set({ edits: [{ kind: "set", path: ["x"] }] }),
        set({ text: "", edits: [] }),
        setSidecar({ edits: [] }),
        set({ patch: [{ path: "" }] }),
        call("apply", { expectedRevision: "" }),
        save({ criterion: " " }),
        save({ match: { kind: "edit" } }),
        save({ match: { kind: "execute" } }),
        save({ match: {} }),
        save({ match: { kind: "read", command: "cat x" } }),
        save({ durationMs: 91 * 86_400_000 }),
        save({ durationMs: 0 }),
      ],
    },
  },
  {
    name: "a revision that is not the file's",
    input: {
      files: files(COMMENTED, EMPTY_SIDECAR),
      steps: [
        read(),
        set({ text: "version: 1\n" }),
        ...["<read.revision>", "", "<now.permissions>"].flatMap((expectedRevision) => [
          set({ expectedRevision, text: "version: 1\nstoreDir: .other\n" }),
          set({ expectedRevision, ...preview, text: "not: [valid" }),
        ]),
        setSidecar({ expectedRevision: "<now.config>", text: "{}" }),
        setSidecar({ expectedRevision: "", ...preview, text: "{" }),
        { files: { [CONFIG]: null, [SIDECAR]: null } },
        set({ expectedRevision: "<read.revision>", text: "version: 1\n" }),
        setSidecar({ expectedRevision: "gone", text: "{}" }),
      ],
    },
  },
  {
    name: "a very long text",
    input: {
      files: files(ONE_AGENT),
      steps: [
        set({ text: { repeat: "# a line of nothing much, forty characters\n", times: 5000 } }),
        set(patch(["storeDir", "x"])),
        set({ edits: [{ kind: "insert", path: ["workflows"], index: 0, value: "a" }] }),
        set({ patch: [{ path: "storeDir", value: { repeat: "long ", times: 3000 } }] }),
      ],
    },
  },
];

const sidecar = [
  {
    name: "the sidecar is written in its own form",
    input: {
      files: files(ONE_AGENT),
      steps: [
        { listen: "app" },
        setSidecar({ text: saved([{ match: { kind: "edit", pathPrefix: "src" }, decision: "allow" }]) }),
        setSidecar({
          text: {
            agents: {
              zeta: {
                rules: [
                  {
                    decision: "deny",
                    match: { path: "b", kind: "edit" },
                    grantedFor: "g",
                    addedAt: "2025-01-01T00:00:00.000Z",
                  },
                ],
              },
              alpha: { rules: [] },
              10: { rules: [TYPED] },
              9: { rules: [{ ...TYPED, expiresAt: "2027-01-01T00:00:00.000Z" }] },
            },
            version: 3,
          },
        }),
        setSidecar(patch(["agents.zeta"], ["agents.claude.rules[0]", TYPED])),
        setSidecar(patch(["agents.claude.rules[0].decision", "deny"], ["agents.claude.rules[0].grantedFor", "x"])),
        setSidecar({ text: "{}" }),
        setSidecar(patch()),
        setSidecar({ text: "null" }),
      ],
    },
  },
  {
    name: "what the sidecar's writer refuses",
    input: {
      files: files(ONE_AGENT),
      steps: [
        setSidecar({ text: { version: 1, default: "allow", agents: {} } }),
        setSidecar({ ...preview, text: { version: 1, default: "allow", agents: {} } }),
        setSidecar(patch(["default", "allow"])),
        // An empty text is a valid document to the check, and none to the writer.
        setSidecar({ ...preview, text: "" }),
        setSidecar({ text: "" }),
        setSidecar({ text: "{" }),
        setSidecar({ ...preview, text: '{\n  "a": 1,\n}' }),
        setSidecar({ text: "[]" }),
        setSidecar({ text: "3" }),
        setSidecar({ text: { version: 2 } }),
        setSidecar({
          ...preview,
          text: { version: 9, agents: { a: { rules: [{ decision: "maybe" }, { match: 1 }] } } },
        }),
        setSidecar({ text: saved([JUDGED], 3) }),
        setSidecar({ text: saved([{ ...JUDGED, match: { kind: "read", path: "/etc/passwd" } }], 4) }),
        setSidecar({ text: saved([{ ...TYPED, expiresAt: "2027-01-01T00:00:00.000Z" }], 1) }),
      ],
    },
  },
  {
    name: "a sidecar of a version from later is not replaced",
    input: {
      files: files(ONE_AGENT, { version: 7, agents: {}, more: true }),
      steps: [
        { listen: "app" },
        setSidecar({ text: "{}" }),
        setSidecar(patch(["version", 1])),
        { files: files(undefined, { version: "1", agents: {} }) },
        setSidecar({ text: "{}" }),
        { files: files(undefined, "{ broken") },
        setSidecar({ text: saved([TYPED]) }),
        { files: files(undefined, "[1]") },
        setSidecar(patch(["agents.claude.rules[0]", TYPED])),
        setSidecar(patch(["[1].x", TYPED])),
        setSidecar(patch(["[2]", TYPED])),
        { files: files(undefined, "{ broken") },
        setSidecar(patch(["agents.claude.rules[0]", TYPED])),
      ],
    },
  },
  {
    name: "patches of a sidecar",
    input: {
      files: files(ONE_AGENT, saved([TYPED, { ...TYPED, decision: "deny" }])),
      steps: [
        ...[
          [["agents.claude.rules[0]"]],
          [["agents.claude.rules[1]"]],
          [["agents.claude.rules[2]", TYPED]],
          [["agents.claude.rules[2].decision", "ask"]],
          [["agents.claude.rules[4].decision", "ask"]],
          [["agents.claude.rules[4]"]],
          [["agents.claude.rules[4294967295]", TYPED]],
          [["agents.claude.rules[1000000000000000000000]", TYPED]],
          [["agents.claude.rules.length", 0]],
          [["agents.claude.rules.length"]],
          [["agents.claude.rules.1e9", TYPED]],
          [["agents.claude.rules[0].match.kind[1]", "x"]],
          [["agents.claude.__proto__", "x"]],
          [["agents.constructor.rules", [TYPED]]],
          [["agents.codex.prototype"]],
          [["agents.codex.rules[1]", TYPED]],
          [["agents.codex.rules[0]", TYPED]],
          [
            ["agents.claude.rules.name", "x"],
            ["agents.claude.rules.name.deep", "y"],
          ],
          [["version"]],
          [
            ["agents.claude.rules", null],
            ["agents.claude.rules[1]", TYPED],
          ],
          [
            ["agents.claude.rules", null],
            ["agents.claude.rules[0]", TYPED],
          ],
          [
            ["agents[0].rules", []],
            ["agents[10].rules", []],
            ["agents.9.rules", []],
          ],
          [["agents"]],
        ].map((entries) => setSidecar({ ...preview, ...patch(...entries) })),
        setSidecar(patch(["agents.claude.rules", [TYPED]])),
      ],
    },
  },
  {
    name: "a grant recorded after the client read is not dropped",
    input: {
      files: files(ONE_AGENT),
      steps: [
        { listen: "app" },
        read("permissions"),
        { files: files(undefined, saved([TYPED], 1, "codex")) },
        call("announce", { document: "permissions" }),
        setSidecar({ expectedRevision: "<read.revision>", text: saved([TYPED]) }),
        // Between the compare before the lock and the one under it.
        setSidecar(
          { text: saved([TYPED]) },
          { on: { "authorize:3": { files: files(undefined, saved([], 1, "codex")) } } },
        ),
        // And between the write of the new bytes and the rename.
        setSidecar(
          { text: saved([TYPED]) },
          { on: { "authorize:4": { files: files(undefined, saved([TYPED], 1, "codex")) } } },
        ),
        read("permissions"),
      ],
    },
  },
];

const authority = [
  {
    name: "the writer's authority is asked again at each step of a write of the configuration",
    input: {
      files: files(ONE_AGENT),
      steps: [
        { listen: "app" },
        ...[1, 2, 3, 4, 5, 6].map((time) =>
          set({ text: "roles: {}\n" }, { on: { [`authorize:${time}`]: { refuse: "revoked" } } }),
        ),
        ...[1, 2].map((time) =>
          set({ ...preview, text: "roles: {}\n" }, { on: { [`authorize:${time}`]: { refuse: "revoked" } } }),
        ),
        set({ text: "roles: {}\n" }, { checks: [] }),
        set({ text: "program: {}\n" }, { checks: ["judged"] }),
      ],
    },
  },
  {
    name: "the writer's authority is asked again at each step of a write of the sidecar",
    input: {
      files: files(ONE_AGENT, EMPTY_SIDECAR),
      steps: [
        { listen: "app" },
        ...[1, 2, 3, 4, 5].map((time) =>
          setSidecar({ text: saved([TYPED]) }, { on: { [`authorize:${time}`]: { refuse: "revoked" } } }),
        ),
        setSidecar({ text: saved([JUDGED], 4) }, { checks: [] }),
        setSidecar({ text: saved([]) }, { checks: ["judged"] }),
      ],
    },
  },
  {
    name: "refusals come before anything the document would say",
    input: {
      files: files("agents: [broken\n"),
      steps: [
        set({ expectedRevision: "stale", text: "worse: [" }, { on: { "authorize:1": { refuse: "not permitted" } } }),
        set({ expectedRevision: "stale", text: "worse: [" }, { on: { "authorize:3": { refuse: "not permitted" } } }),
        set(
          { expectedRevision: "stale", ...preview, text: "[" },
          { on: { "authorize:2": { refuse: "not permitted" } } },
        ),
        setSidecar({ expectedRevision: "stale", text: "[" }, { on: { "authorize:2": { refuse: "not permitted" } } }),
        // A stale revision comes before what is wrong with the text, and that before a bad patch.
        set({ expectedRevision: "stale", text: "worse: [" }),
        setSidecar({ expectedRevision: "stale", text: "[" }),
      ],
    },
  },
  {
    name: "the file is changed by somebody else during a write",
    input: {
      files: files(ONE_AGENT),
      steps: [
        { listen: "app" },
        ...[1, 2, 3, 4, 5].flatMap((time) => [
          { files: files(ONE_AGENT) },
          set(
            { text: `${ONE_AGENT}# mine\n` },
            { on: { [`authorize:${time}`]: { files: files(`${ONE_AGENT}# theirs\n`) } } },
          ),
        ]),
        { files: files(ONE_AGENT) },
        set({ text: `${ONE_AGENT}# mine\n` }, { on: { "authorize:3": { files: { [CONFIG]: null } } } }),
        set({ text: ONE_AGENT }, { on: { "authorize:3": { files: files(ONE_AGENT) } } }),
      ],
    },
  },
  {
    name: "a writer whose lock was taken away writes nothing",
    input: {
      files: files(ONE_AGENT, EMPTY_SIDECAR),
      steps: [
        ...[2, 3, 4].map((time) =>
          set({ text: "roles: {}\n" }, { on: { [`authorize:${time}`]: { files: { [`${CONFIG}.lock`]: null } } } }),
        ),
        set(
          { text: "roles: {}\n" },
          {
            on: {
              "authorize:3": { files: { [`${CONFIG}.lock`]: null, [`${CONFIG}.lock/owner.1.somebody.json`]: "{}" } },
            },
          },
        ),
        { files: { [`${CONFIG}.lock`]: null } },
        setSidecar({ text: saved([TYPED]) }, { on: { "authorize:3": { files: { [`${SIDECAR}.lock`]: null } } } }),
        save({}, { on: { "authorize:2": { files: { [`${SIDECAR}.lock`]: null } } } }),
      ],
    },
  },
  {
    name: "half of a write is gone before its rename",
    input: {
      files: files(ONE_AGENT),
      steps: [
        // The folder itself goes: neither the rename nor the lock's release finds anything.
        set(
          { text: "roles: {}\n" },
          { on: { "authorize:5": { files: { [CONFIG]: null, [`${CONFIG}/in`]: "the way" } } } },
        ),
        { files: { [CONFIG]: null } },
        set({ text: "roles: {}\n" }),
      ],
    },
  },
  {
    name: "a change to judged rules asks for the grant",
    input: {
      files: files(ONE_AGENT),
      steps: [
        ...["judged:1", "judged:2", "judged:3"].map((time) =>
          setSidecar({ text: saved([JUDGED], 4) }, { on: { [time]: { refuse: "no permissions.grant" } } }),
        ),
        setSidecar({ text: saved([JUDGED], 4) }),
        ...[
          saved([{ ...JUDGED, judge: { criterion: "Reading anything." } }], 4),
          saved([], 1),
          saved([JUDGED], 4, "codex"),
          saved([JUDGED, JUDGED], 4),
          saved([{ ...JUDGED, addedAt: "2025-01-01T00:00:00.000Z" }], 4),
          saved([{ ...JUDGED, expiresAt: "2027-01-01T00:00:00.000Z" }], 4),
          saved([{ ...JUDGED, match: { scope: "workspace", kind: "read" } }], 4),
        ].map((text) => setSidecar({ text }, { on: { judged: { refuse: "no permissions.grant" } } })),
        // An ordinary grant beside it does not, wherever it goes.
        setSidecar({ text: saved([TYPED, JUDGED], 4) }),
        setSidecar(patch(["agents.codex.rules[0]", TYPED])),
        setSidecar({ ...preview, text: saved([]) }),
      ],
    },
  },
  {
    name: "a sidecar that cannot be read has no judged rules",
    input: {
      files: files(ONE_AGENT, saved([TYPED, JUDGED], 3)),
      steps: [
        setSidecar({ text: saved([TYPED, JUDGED], 4) }, { on: { judged: { refuse: "no permissions.grant" } } }),
        setSidecar({ text: saved([TYPED], 1) }),
      ],
    },
  },
  {
    name: "judged rules and the judge's settings in the configuration ask for the grant",
    input: {
      files: files(ONE_AGENT),
      steps: [
        ...[
          `${ONE_AGENT}      rules:\n        - match: { kind: read, scope: workspace }\n          judge: { criterion: "Reading the docs." }\n`,
          `${ONE_AGENT}review: { plainRules: { enabled: true } }\n`,
          `${ONE_AGENT}review: { plainRules: {} }\n`,
        ].map((text) => set({ text }, { on: { judged: { refuse: "no permissions.grant" } } })),
        set({ text: `${ONE_AGENT}review: { plainRules: { enabled: true, judge: { a: 1, b: 2 } } }\n` }),
        ...[
          `${ONE_AGENT}review: { plainRules: { judge: { b: 2, a: 1 }, enabled: true } }\n`,
          `${ONE_AGENT}review: { plainRules: { judge: { a: 1, b: 2 }, enabled: true, unknown: 3 } }\n`,
          `${ONE_AGENT}review: { plainRules: { judge: { a: 1, b: 2 }, enabled: true, experimental: { kinds: { edits: true } } } }\n`,
          `${ONE_AGENT}review: {}\n`,
          `${ONE_AGENT}# without a review\n`,
        ].map((text) => set({ text })),
        // A change under the writer's hands turns an ordinary edit into one that needs the grant.
        set(
          { text: `${ONE_AGENT}# mine\n` },
          { on: { "authorize:4": { files: files(`${ONE_AGENT}review: { plainRules: { enabled: true } }\n`) } } },
        ),
      ],
    },
  },
  {
    name: "the judge's settings are compared by what is in a date, bytes, a set or an ordered map",
    input: {
      files: files(limited("null")),
      steps: [
        ...["!!timestamp 2026-01-01", "!!binary aGk=", "!!set { a, b }", "!!omap [a: 1]"].map((value) =>
          set({ text: limited(value) }, { on: { judged: { refuse: "no permissions.grant" } } }),
        ),
        ...[
          "!!timestamp 2026-01-01",
          "!!timestamp 2026-01-01T00:00:00Z",
          "'2026-01-01T00:00:00.000Z'",
          "!!timestamp 2027-01-01",
          "!!binary aGk=",
          "!!binary aGo=",
          "!!set { a, b }",
          "!!set { a, c }",
          "!!omap [a: 1]",
          "{}",
          "null",
        ].map((value) => set({ text: limited(value) })),
      ],
    },
  },
  {
    name: "the judge's settings are compared as values, where JSON writes the same",
    input: {
      files: files(limited("null")),
      steps: [
        ...[".inf", "-.inf", ".nan", "[.nan]", "[null]", "{ a: .inf }", "{ a: null }", "0"].flatMap((value) => [
          set({ text: limited(value) }, { on: { judged: { refuse: "no permissions.grant" } } }),
          set({ text: limited(value) }),
          set({ text: `${limited(value)}# only a comment\n` }, { on: { judged: { refuse: "no permissions.grant" } } }),
        ]),
        ...["0.0", "0x0", "1", "1.0", "{ a: 1, b: 2 }", "{ b: 2, a: 1 }", "!!set { a, b }", "!!set { b, a }"].map(
          (value) => set({ text: limited(value) }),
        ),
        ...["!!omap [a: 1, b: 2]", "!!omap [b: 2, a: 1]", "!!omap [a: 1, b: .nan]", "!!omap [a: 1, b: null]"].map(
          (value) => set({ text: limited(value) }),
        ),
      ],
    },
  },
  {
    name: "without a separate grant, the ordinary authority answers for judged rules",
    input: {
      files: files(ONE_AGENT),
      steps: [
        setSidecar({ text: saved([JUDGED], 4) }, { checks: ["authorize"] }),
        set({ text: `${ONE_AGENT}review: { plainRules: { enabled: true } }\n` }, { checks: ["authorize"] }),
      ],
    },
  },
];

const HOUR = 3_600_000;
const judging = [
  {
    name: "a judged rule is saved, found again, and extended",
    input: {
      files: files(ONE_AGENT),
      steps: [
        { listen: "app" },
        get(),
        save({ durationMs: HOUR }),
        save({ durationMs: HOUR / 2 }),
        save({ durationMs: 2 * HOUR }),
        save({}),
        save({}),
        save({ durationMs: HOUR }),
        save({ criterion: "  Reading, trimmed.  " }),
        save({ match: { kind: "search", pathPrefix: "docs/", titlePattern: "^Search" } }),
        get(),
      ],
    },
  },
  {
    name: "a judged rule beside what is there",
    input: {
      files: files(ONE_AGENT, {
        version: 3,
        agents: {
          claude: { rules: [TYPED, { ...TYPED, decision: "deny", expiresAt: "2027-01-01T00:00:00.000Z" }] },
          codex: { rules: [TYPED] },
        },
      }),
      steps: [save({}), get()],
    },
  },
  {
    name: "judged rules that are refused",
    input: {
      files: files(ONE_AGENT),
      steps: [
        save({ agentId: "nobody" }),
        save({ match: { kind: "read", path: "../other/secret.txt" } }),
        save({ match: { kind: "read", path: "/etc/passwd" } }),
        save({ match: { kind: "read", titlePattern: "(" } }),
        save({ match: { kind: "read", titlePattern: "(a+)+$" } }),
        { files: files("agents: 3\n") },
        save({}),
        { files: files("agents: [\n") },
        save({}),
        { files: { [CONFIG]: null } },
        save({}),
        // A sidecar that is no JSON is in the Rust test of its own.
        { files: files(ONE_AGENT, { version: 7 }) },
        save({}),
        { files: files(ONE_AGENT, saved([JUDGED], 1)) },
        save({}),
      ],
    },
  },
  {
    name: "the authority to save a judged rule is asked again under the lock",
    input: {
      files: files(ONE_AGENT),
      steps: [
        { listen: "app" },
        ...[1, 2, 3, 4].map((time) => save({}, { on: { [`authorize:${time}`]: { refuse: "revoked" } } })),
        save(
          { criterion: "Changed under it." },
          { on: { "authorize:3": { files: files(undefined, saved([TYPED])) } } },
        ),
        save(
          { criterion: "Changed before it." },
          { on: { "authorize:2": { files: files(undefined, saved([TYPED])) } } },
        ),
        save({ criterion: "Without one." }, { checks: [] }),
      ],
    },
  },
  {
    name: "the rule's agent is looked up in the active configuration",
    input: {
      files: files("agents: [{ id: saved, command: a }]\n"),
      provider: { config: { agents: [{ id: "active", command: "a" }] }, revision: "r" },
      steps: [
        save({ agentId: "saved" }),
        save({ agentId: "active" }),
        { provider: { config: { agents: 3 } } },
        save({ agentId: "active" }),
      ],
    },
  },
];

const applying = (params = {}, rest) =>
  call(
    "apply",
    { expectedRevision: "<now.config>", expectedGeneration: "<operatorStatus.activeGeneration>", ...params },
    rest,
  );
const status = call("operatorStatus");
const activation = [
  {
    name: "saving waits, checking does not activate, and applying does",
    input: {
      provider: {
        config: {},
        revision: "",
        workflows: [
          { id: "a", version: "1" },
          { id: "b", version: "2", removed: true },
        ],
      },
      steps: [
        { listen: "app" },
        status,
        get(),
        set({ expectedRevision: "", text: "# saved\nroles: {}\n" }),
        applying(preview),
        applying(),
        get(),
        setSidecar({ text: saved([TYPED]) }),
        call("announce", { document: "config" }),
        { silence: "app" },
        set({ text: "# only a comment\n" }),
        status,
        applying(),
      ],
    },
  },
  {
    name: "without generations there is nothing to apply",
    input: {
      files: files(ONE_AGENT),
      steps: [
        status,
        call("about"),
        call("apply", { expectedRevision: "", expectedGeneration: "x" }),
        call("apply", { expectedRevision: "", expectedGeneration: "x" }, { on: { "authorize:1": { refuse: "no" } } }),
        call("apply", { expectedRevision: "", expectedGeneration: "x" }, { on: { "authorize:2": { refuse: "no" } } }),
      ],
    },
  },
  {
    name: "what is saved and what is active are two things",
    input: {
      files: files("agents: [{ id: saved, command: a }]\n", saved([TYPED], 1, "active")),
      provider: {
        config: { agents: [{ id: "active", command: "a", permissions: { default: "deny" } }] },
        revision: "r",
      },
      steps: [
        get(),
        { provider: { state: "restart-required", restartRequired: ["storeDir"] } },
        get(),
        set(patch(["storeDir", "x"])),
        set({ ...preview, ...patch(["storeDir", "y"]) }),
        { provider: { config: { agents: "none" }, state: undefined } },
        get(),
        { provider: { config: null } },
        get(),
        { files: files("agents: [\n") },
        get(),
        status,
        applying(),
        { files: files("null\n") },
        status,
      ],
    },
  },
  {
    name: "a revision or a generation that is no longer so",
    input: {
      files: files(ONE_AGENT),
      provider: { config: {}, revision: "" },
      steps: [
        status,
        applying({ expectedRevision: "" }),
        applying({ expectedRevision: "stale" }),
        { provider: { fails: { apply: { code: "CONFIG_STALE", message: "active configuration changed" } } } },
        applying(),
        {
          provider: {
            fails: { apply: { message: "out of memory" }, status: { code: "STORE_CORRUPT", message: "no" } },
          },
        },
        applying(),
        status,
        get(),
        // The save is on disk, and only its answer fails.
        set({ text: "roles: {}\n" }),
        read(),
      ],
    },
  },
  {
    name: "a candidate that is refused",
    input: {
      files: files(ONE_AGENT),
      provider: { config: {}, revision: "", refuses: [{ path: "workflows", message: "no such file" }] },
      steps: [{ listen: "app" }, status, applying(preview), applying(), status],
    },
  },
  {
    name: "an agent called __proto__",
    input: {
      files: files(
        "agents:\n  - { id: __proto__, command: a }\n  - { id: other, command: a }\n",
        '{"version":1,"agents":{"__proto__":{"rules":[{"match":{"kind":"read"},"decision":"deny"}]}}}',
      ),
      steps: [
        get(),
        set({ ...preview, ...patch(["storeDir", "x"]) }),
        set({ text: "agents:\n  - { id: constructor, command: a }\n" }),
        get(),
        setSidecar({ ...preview, ...patch(["agents.other.rules", []]) }),
        setSidecar({ text: saved([TYPED], 1, "constructor") }),
        get(),
      ],
    },
  },
  {
    name: "the authority and the file are looked at again around each step of an apply",
    input: {
      files: files(ONE_AGENT),
      provider: { config: {}, revision: "" },
      steps: [
        { listen: "app" },
        status,
        ...[1, 2, 3, 4, 5, 6, 7].map((time) => applying({}, { on: { [`authorize:${time}`]: { refuse: "revoked" } } })),
        ...["authorize:1", "authorize:2", "authorize:3", "authorize:4", "assets", "persist"].flatMap((time) => [
          { files: files(ONE_AGENT) },
          applying({}, { on: { [time]: { files: files("roles: {}\n") } } }),
          status,
        ]),
        applying({}, { checks: [] }),
      ],
    },
  },
  {
    name: "listeners come and go, and hear in the order they came",
    input: {
      files: files(ONE_AGENT),
      provider: { config: {}, revision: "" },
      steps: [
        { listen: "first" },
        { listen: "second" },
        call("announce", { document: "config" }),
        { activated: { workflows: [{ id: "w", version: "3" }] } },
        { silence: "first" },
        { activated: {} },
        call("announce", { document: "permissions" }),
        { silence: "second" },
        call("announce", { document: "config" }),
        { activated: {} },
      ],
    },
  },
  {
    name: "one write inside another's check waits for nothing of the other document",
    input: {
      files: files(ONE_AGENT),
      steps: [
        { listen: "app" },
        set(
          { text: "roles: {}\n" },
          { on: { "authorize:4": { steps: [setSidecar({ text: saved([TYPED]) }), save({}), get()] } } },
        ),
        setSidecar({ text: saved([]) }, { on: { "authorize:3": { steps: [set(patch(["storeDir", "x"]))] } } }),
      ],
    },
  },
];

const TINY = `id: tiny
name: Tiny
version: "1"
start: start
nodes:
  start: { type: start }
  done: { type: end }
edges:
  - { from: start, to: done }
`;
const draft = (name, params, rest) => call(`drafts.${name}`, { workflowId: "tiny", ...params }, rest);
const drafting = [
  {
    name: "a workflow draft is published through the model's own lock and generations",
    input: {
      files: { [CONFIG]: "workflows: ['workflows/*.yaml']\ntemplates: []\n", "workflows/tiny.yaml": TINY },
      provider: { config: {}, revision: "", context: { templates: ["known"] }, customNodeTypes: ["custom:deploy"] },
      steps: [
        { listen: "app" },
        draft("open"),
        draft("apply", {
          expectedRevision: 0,
          ops: [
            { op: "addNode", id: "ask", node: { type: "agent", agent: "a", template: "unknown" } },
            { op: "addEdge", from: "start", to: "ask" },
          ],
        }),
        draft("apply", { expectedRevision: 1, ops: [{ op: "removeNode", id: "ask", detach: true }] }),
        draft("apply", { expectedRevision: 2, ops: [{ op: "setWorkflow", name: "Renamed" }] }),
        draft("review", { expectedRevision: 3 }),
        draft("publish", { expectedRevision: 3, reviewToken: "<drafts.review.reviewToken>" }),
        get(),
      ],
    },
  },
];

export default {
  scripts: {
    run: play,
    cases: [...reading, ...effective, ...writing, ...sidecar, ...authority, ...judging, ...activation, ...drafting],
  },
};
