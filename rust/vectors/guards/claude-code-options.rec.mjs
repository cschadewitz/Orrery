// An agent's `claudeCode` config on both Claude routes, from packages/agents/src/claude-code-options.ts.
import {
  claudeCodeOptions,
  claudeSdkSettingOptions,
  withClaudeCodeOptions,
} from "../../../packages/agents/src/claude-code-options.js";

const paths = {
  readOnly: ["/cfg/orrery.yaml", "/cfg/.orrery"],
  noAccess: ["/cfg/auth", "/cfg/.orrery/private-execution"],
  agentAreas: ["/cfg/.orrery/work"],
};
const none = { readOnly: [], noAccess: [] };
const hosts = { allowedDomains: ["registry.npmjs.org"], allowUnixSockets: ["/var/run/docker.sock"] };
const configs = [
  undefined,
  {},
  { sandbox: "off" },
  { sandbox: "on" },
  { sandbox: "on", settingSources: ["user"] },
  { sandbox: "on", settingSources: [] },
  { settingSources: [] },
  { settingSources: ["user", "local"] },
  { settingSources: ["user", "project", "local"] },
  { settingSources: ["project", "local"] },
  { sandbox: {}, settingSources: [] },
  { sandbox: { network: {} } },
  { sandbox: { network: {} }, settingSources: [] },
  { sandbox: { writePaths: [], network: { allowedDomains: [], allowUnixSockets: [] } }, settingSources: [] },
  { sandbox: { network: hosts }, settingSources: [] },
  { sandbox: { writePaths: ["/nowhere/cache"], network: hosts }, settingSources: [] },
];
const settings = { hooks: { PreToolUse: [] } };
const hook = { claudeCode: { options: { settings } } };

export default {
  acp: {
    run: ({ config, paths }) => claudeCodeOptions(config, paths),
    cases: configs.flatMap((config) => [undefined, paths, none].map((paths) => ({ input: { config, paths } }))),
  },
  sdk: {
    run: ({ config, paths, where }) => claudeSdkSettingOptions(config, paths, where),
    cases: configs.flatMap((config) =>
      [undefined, paths, { ...none, readOnly: ["/cfg/x"] }].flatMap((paths) =>
        [{}, { remote: true }, { hostAsks: true }].map((where) => ({ input: { config, paths, where } })),
      ),
    ),
  },
  meta: {
    run: ({ meta, options }) => withClaudeCodeOptions(meta, options),
    cases: [
      { input: { options: { settingSources: ["user"] } } },
      { input: { meta: hook, options: { settingSources: [], settings: { sandbox: { enabled: true } } } } },
      { input: { meta: hook, options: { settings: { hooks: {} } } } },
      { input: { meta: { claudeCode: { options: { settingSources: [] } } }, options: { settingSources: ["user"] } } },
      {
        input: {
          meta: { first: 1, claudeCode: { options: { settings, model: "m" }, other: 2 }, last: 3 },
          options: { settings: { env: {} }, title: "t" },
        },
      },
      { input: { meta: { other: 1 }, options: {} } },
    ],
  },
};
