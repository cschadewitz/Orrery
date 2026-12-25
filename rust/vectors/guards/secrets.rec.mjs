// What a secret's approval is bound to, a host and a source, from packages/agents/src/secrets.ts.
import { secretHostBinding, secretSourceBinding } from "../../../packages/agents/src/secrets.ts";

const ssh = {
  id: "box",
  type: "ssh",
  host: "build.example",
  sshArgs: [],
  sshBinary: "ssh",
  remoteShell: "bash -lc",
  connectTimeoutMs: 15000,
};

export default {
  host: {
    run: (spec) => secretHostBinding(spec),
    cases: [
      { name: "local", input: { id: "local", type: "local" } },
      { name: "another local id", input: { id: "here", type: "local" } },
      { name: "ssh", input: ssh },
      { name: "ssh with every endpoint field", input: { ...ssh, user: "dev", port: 2222, identityFile: '/k/é "id"' } },
      { name: "ssh arguments", input: { ...ssh, sshArgs: ["-o", "ProxyJump=bastion"] } },
      {
        name: "tuning does not count",
        input: { ...ssh, id: "other", workspaceRoot: "/w", maxSessions: 2, connectTimeoutMs: 1 },
      },
    ],
  },
  source: {
    run: (source) => secretSourceBinding(source),
    cases: [
      { name: "a variable", input: { provider: "env", name: "GITHUB_TOKEN" } },
      { name: "a file", input: { provider: "file", path: "/etc/orrery/token" } },
      { name: "a Windows file", input: { provider: "file", path: "C:\\keys\\\u20ac.txt" } },
    ],
  },
};
