// The hook contract's pure functions (packages/core/src/hooks), as orrery_core::hooks ports them.
import {
  HOOK_DECISION_VALUES,
  HOOK_EVENTS,
  HOOK_EVENT_CONTEXT,
  HOOK_SCOPES,
  HOOK_TEMPLATE_FIELDS,
  HookDefinitionSchema,
  atLeastAsStrict,
  canonicalHookJson,
  expandHookWord,
  formatHookIssuePath,
  hookCommandVariables,
  hookDecisionOrder,
  hookEventHasRun,
  hookEventNameProblem,
  hookFailureDecision,
  hookHandlerKind,
  hookHttpUrlMessage,
  hookHttpUrlRefusal,
  hookOrreryToolKind,
  hookOrreryToolRefusal,
  hookPathContains,
  hookPathRules,
  hookScopeSeesEvent,
  hookSecretRefs,
  hookTemplateFieldPresence,
  hookTimeoutSeconds,
  hookToolHandlerIssues,
  hookTrustDocument,
  hookTrustHash,
  isHookFixedEvent,
  isHookGateEvent,
  isHookLoopbackAddress,
  isHookLoopbackHost,
  parseHookRef,
  resolveHookTemplate,
  strictest,
  strongestHookDecision,
} from "@orrery/core";

const command = { program: "/opt/hooks/deny-prod.mjs", interpreter: "node", args: ["--strict"] };
const definitions = [
  {
    id: "no-prod-psql",
    event: "tool.pre",
    match: { kind: "execute", tool: "*psql*" },
    command,
    timeout: 5,
    env: { MODE: "enforce", TOKEN: { secret: "pager-token" } },
  },
  {
    id: "same",
    event: ["tool.pre"],
    env: { b: "é\u2028\u{1f600}", a: "" },
    command: { args: [], program: "C:\\x.cmd", shell: "cmd" },
    payload: "full",
    enabled: false,
    coverage: "required",
  },
  {
    id: "web",
    event: ["run.finished", "run.started"],
    http: {
      url: "https://x.example/",
      signingKey: { secret: "sign" },
      headers: { "X-B": "1", Authorization: { secret: "t" } },
    },
  },
  {
    id: "page",
    event: "run.finished",
    mcp: { server: "pager", tool: "page", input: { r: { field: "run.id" }, n: 2, f: 1.5e21, no: null, yes: true } },
  },
  { id: "tool", event: "step.finished", orrery: { tool: "cancel_run" }, onFailure: undefined },
  {
    id: "gate",
    event: "step.completing",
    match: { node: ["a", "b"], artifactKind: "review" },
    command: { program: "/x" },
    onFailure: "continue",
  },
].map((definition) => HookDefinitionSchema.parse(definition));

const origins = [
  { scope: "daemon" },
  { scope: "workflow", workflowId: "ai-sdlc" },
  { scope: "node", workflowId: "ai-sdlc", nodeId: "build_1" },
];
const digest = `sha256:${"0123456789abcdef".repeat(4)}`;

const URLS = [
  "https://hooks.example.com/orrery",
  "https://HOOKS.example.com:443/a/../orrery",
  "https://hooks.example.com",
  "https://hooks.example.com?",
  "https://hooks.example.com/?q=a b#frag",
  "https://a.b.corp.example/orrery",
  "https://a.corp.example/orrery/more",
  "https://evil.example/hooks.example.com/x",
  "https://hooks.example.com.evil.example/x",
  "https://hooks.example.com:8443/orrery",
  "https://user:pass@hooks.example.com/orrery",
  "https://hooks.example.com@evil.example/orrery",
  "https://@hooks.example.com/orrery",
  "https://bücher.example/é",
  "http://hooks.example.com/orrery",
  "http://127.0.0.1:8080/x",
  "http://127.1:9/x",
  "http://0x7f.1/x",
  "http://localhost:9/x",
  "http://localhost.evil.example/x",
  "http://[::1]:9/x",
  "http://[::ffff:127.0.0.1]:9/x",
  "http://10.0.0.1/x",
  "ftp://hooks.example.com/x",
  "file:///etc/passwd",
  "not a url",
  "",
];
const LISTS = [
  null,
  [],
  ["https://hooks.example.com/*", "https://*.corp.example/orrery", "http://127.0.0.1:*/*"],
  ["https://*", "http://*"],
  ["https://*/*", "http://*/*"],
  ["https://HOOKS.example.com:443/orrery", "hooks.example.com/*"],
  ["https://hooks.example.com/orrery#frag", "http://[::1]:*/*", "http://localhost:*/*"],
  ["https://a@b/*", "https:///x", "https://hooks.example.com:*/orrery", "https://hooks.*?*"],
  ["https://bücher.example/*", "https://b*.example/*", "https://xn--*/*"],
];

const pick = (random, list) => list[Math.floor(random() * list.length)];
const json = (random, depth) => {
  const kind = Math.floor(random() * (depth > 0 ? 7 : 5));
  if (kind === 0) return null;
  if (kind === 1) return random() < 0.5;
  if (kind === 2) return pick(random, [0, -1, 1.5, 1e21, 1e-7, 123456789012, 0.1]);
  if (kind <= 4) return pick(random, ["", "a", "é", '\u2028\n\t"\\', "\u{1f600}", "\ufffd", "\u0000"]);
  const keys = ["b", "a", "10", "9", "é", "\u{1f600}", "\uffff", "A", ""];
  if (kind === 5) return Array.from({ length: Math.floor(random() * 4) }, () => json(random, depth - 1));
  return Object.fromEntries(
    Array.from({ length: Math.floor(random() * 5) }, () => [pick(random, keys), json(random, depth - 1)]),
  );
};

export default {
  events: {
    run: (event) => ({
      gate: isHookGateEvent(event),
      fixed: isHookFixedEvent(event),
      timeout: hookTimeoutSeconds(event),
      context: HOOK_EVENT_CONTEXT[event],
      order: hookDecisionOrder(event),
      strongest: strongestHookDecision(event),
      failure: [
        hookFailureDecision(event),
        hookFailureDecision(event, "block"),
        hookFailureDecision(event, "continue"),
      ],
      hasRun: hookEventHasRun(event),
      scopes: HOOK_SCOPES.filter((scope) => hookScopeSeesEvent(scope, event)),
      fields: HOOK_TEMPLATE_FIELDS.map((field) => hookTemplateFieldPresence(event, field)),
    }),
    cases: HOOK_EVENTS.map((event) => ({ name: event, input: event })),
  },
  problem: {
    run: hookEventNameProblem,
    cases: ["peer.anything", "effect.settled", "run.done", "", 1, null].map((input) => ({ input })),
  },
  strictest: {
    run: (event) => {
      const answer = (work) => {
        try {
          return work();
        } catch (error) {
          return error.message;
        }
      };
      return [strictest(event)].concat(
        HOOK_DECISION_VALUES.flatMap((a) =>
          HOOK_DECISION_VALUES.map((b) => [
            answer(() => strictest(event, a, b)),
            answer(() => atLeastAsStrict(event, a, b)),
          ]),
        ),
      );
    },
    cases: HOOK_EVENTS.map((event) => ({ name: event, input: event })),
  },
  canonical: {
    run: canonicalHookJson,
    *cases({ random }) {
      for (let i = 0; i < 150; i++) yield { input: json(random, 3) };
    },
  },
  trust: {
    run: (subject) => ({ document: hookTrustDocument(subject), hash: hookTrustHash(subject) }),
    *cases() {
      for (const definition of definitions)
        for (const origin of origins) {
          yield { input: { origin, definition } };
          yield { input: { origin, definition, programDigest: digest } };
          yield { input: { origin, definition, programDigest: digest, interpreterPath: "/usr/bin/node" } };
          yield { input: { origin, definition, programDigest: "sha256:ABC" } };
          yield { input: { origin, definition, serverDefinition: `m1:${"0123456789abcdef".repeat(2)}` } };
          yield { input: { origin, definition, programDigest: digest, serverDefinition: "" } };
        }
    },
  },
  definition: {
    run: (definition) => ({ kind: hookHandlerKind(definition), secrets: hookSecretRefs(definition) }),
    cases: definitions.map((definition) => ({ name: definition.id, input: definition })),
  },
  ref: {
    run: parseHookRef,
    cases: [
      "daemon/a",
      "daemon",
      "daemon/a/b",
      "workflow/w/a",
      "workflow/a",
      "node/w/n/a",
      "node/w/n_1/a-b",
      "node/w//a",
      "node/w/n/a/b",
      "repo/a",
      "daemon/a b",
      "daemon/é",
      "",
      "/",
      "toString/a",
    ].map((input) => ({ input })),
  },
  path: {
    run: formatHookIssuePath,
    cases: [[], ["hooks", "list", 2, "match", "tool"], [0], [0, "a"], ["", "a"], ["a", 1, 2]].map((input) => ({
      input,
    })),
  },
  word: {
    run: ({ word, dir, platform }) => expandHookWord(word, hookCommandVariables(dir, platform)),
    *cases() {
      for (const [dir, platform] of [
        ["/c", "posix"],
        ["/", "posix"],
        ["D:\\Config", "win32"],
        ["D:\\", "win32"],
        ["D:/c/", "win32"],
      ])
        for (const word of [
          "${ORRERY_HOOKS_DIR}/a ${ORRERY_CONFIG_DIR}",
          "a ${ORRERY_HOOKS_DIR",
          "${HOME}",
          "${${ORRERY_HOOKS_DIR}}",
          "${}",
          "é${ORRERY_CONFIG_DIR}é}",
          "",
        ])
          yield { input: { word, dir, platform } };
    },
  },
  contains: {
    run: ({ root, child, platform }) => hookPathContains(root, child, hookPathRules(platform)),
    *cases() {
      const posix = ["/", "/a", "/a/", "/a/b", "/ab", "/a/..b", "/A/b", "/a/b/../c", "/b", "/É/x", "/é"];
      const windows = [
        "C:\\",
        "C:\\Work",
        "c:\\work\\x.cmd",
        "C:\\Workshop",
        "D:\\Work",
        "\\\\s\\share\\r",
        "\\\\S\\share\\r\\x",
      ];
      for (const platform of ["linux", "darwin"])
        for (const root of posix) for (const child of posix) yield { input: { root, child, platform } };
      for (const root of windows) for (const child of windows) yield { input: { root, child, platform: "win32" } };
    },
  },
  url: {
    run: ({ url, allowed }) => {
      const refusal = hookHttpUrlRefusal(url, allowed ?? undefined);
      return refusal === undefined ? null : { refusal, message: hookHttpUrlMessage(refusal) };
    },
    *cases() {
      for (const allowed of LISTS) for (const url of URLS) yield { input: { url, allowed } };
    },
  },
  loopback: {
    run: (text) => [isHookLoopbackHost(text), isHookLoopbackAddress(text)],
    cases: [
      "127.0.0.1",
      "127.255.255.255",
      "127.256.0.1",
      "127.0.0",
      "127.0.0.1.",
      "127.0.0.0001",
      "::ffff:127.0.0.1",
      "::ffff:localhost",
      "::1",
      "[::1]",
      "localhost",
      "10.0.0.1",
      "",
    ].map((input) => ({ input })),
  },
  orrery: {
    run: (tool) => ({ kind: hookOrreryToolKind(tool), refusal: hookOrreryToolRefusal(tool) }),
    cases: ["list_runs", "cancel_run", "pause", "get_ui_view", "get_command_status", "start_workflow", "x"].map(
      (input) => ({ input }),
    ),
  },
  handler: {
    run: ({ events, handler }) => hookToolHandlerIssues(events, handler),
    *cases() {
      const input = { r: { field: "run.id" }, s: { field: "step.hostId" }, h: { field: "hookId" }, l: "x" };
      for (const events of [
        ["daemon.started"],
        ["run.admit", "plan.changed"],
        ["step.finished", "remote.changed"],
        ["run.finished"],
      ]) {
        yield { input: { events, handler: { kind: "mcp", value: { server: "s", tool: "t", input } } } };
        yield { input: { events, handler: { kind: "orrery", value: { tool: "cancel_run", input } } } };
        yield { input: { events, handler: { kind: "orrery", value: { tool: "list_runs" } } } };
      }
    },
  },
  template: {
    run: ({ template, envelope }) => resolveHookTemplate(template, envelope),
    *cases() {
      const envelope = {
        hookId: "h",
        run: { id: "run_1", workflowId: "" },
        step: { attempt: 2, id: null },
        redelivery: false,
        daemon: "x",
      };
      yield { input: { envelope } };
      yield {
        input: { template: { r: { field: "run.id" }, a: { field: "step.attempt" }, lit: "x", no: null }, envelope },
      };
      for (const field of HOOK_TEMPLATE_FIELDS) yield { input: { template: { first: 1, x: { field } }, envelope } };
    },
  },
};
