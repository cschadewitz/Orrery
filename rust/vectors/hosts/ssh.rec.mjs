// What an SSH host sends to `ssh` and to the remote shell: arguments, quoting, the secret preamble,
// and the helper's program.
import { HostSpecSchema } from "@orrery/core";
import { shellQuote } from "../../../packages/agents/src/host.ts";
import { secretPreamble, SshHost } from "../../../packages/agents/src/hosts/ssh-host.ts";
import { OWNED_FS_HELPER_SCRIPT } from "../../../packages/agents/src/hosts/ssh-owned-helper-script.ts";
import { ownedHelperCommand } from "../../../packages/agents/src/hosts/ssh-owned-helper.ts";

const box = HostSpecSchema.parse({ id: "box", type: "ssh", host: "build.example" });
const env = (id, name, fills = []) => ({ id, source: { provider: "env", name }, env: fills });
const file = (id, path, fills = []) => ({ id, source: { provider: "file", path }, env: fills });

export default {
  quote: {
    run: shellQuote,
    *cases({ random }) {
      const written = [
        "",
        "plain",
        "a b",
        "it's",
        "''",
        "$(x)",
        "`x`",
        "a\nb",
        "a\n",
        "é",
        "~/x",
        "a=b:c@d%e+f",
        "*",
        "\\",
      ];
      for (const text of written) yield { name: JSON.stringify(text), input: text };
      for (let i = 0; i < 100; i++) {
        const letters = [..."ab/.-_=:@%+ '\"$`\\\n\t!é"];
        const pick = () => letters[Math.floor(random() * letters.length)];
        const text = Array.from({ length: Math.floor(random() * 12) }, pick).join("");
        yield { name: `random ${i}`, input: text };
      }
    },
  },
  args: {
    run: ({ spec, script }) => {
      const host = new SshHost(spec);
      return { base: host.baseArgs(), sftp: host.sftpArgs(), remote: host.remoteCommand(script) };
    },
    cases: [
      { name: "defaults", input: { spec: box, script: "cd /w && exec agent" } },
      { name: "a user", input: { spec: { ...box, user: "ci" }, script: "true" } },
      {
        name: "everything",
        input: {
          spec: {
            ...box,
            user: "ci",
            port: 2222,
            identityFile: "~/.ssh/ci key",
            sshArgs: ["-o", "ProxyJump=bastion"],
            sshBinary: "/opt/ssh",
            remoteShell: "zsh -l   -c",
            connectTimeoutMs: 1001,
            maxSessions: 3,
          },
          script: "echo 'it''s'",
        },
      },
      { name: "an empty user and key", input: { spec: { ...box, user: "", identityFile: "" }, script: "x" } },
      { name: "a second", input: { spec: { ...box, connectTimeoutMs: 1000 }, script: "x" } },
      { name: "less than a second", input: { spec: { ...box, connectTimeoutMs: 1 }, script: "x" } },
      { name: "spaces round the shell", input: { spec: { ...box, remoteShell: " sh\t-c " }, script: "x" } },
    ],
  },
  preamble: {
    run: ({ deliveries, withheld }) => secretPreamble(deliveries, withheld),
    cases: [
      { name: "nothing", input: { deliveries: [], withheld: [] } },
      { name: "withheld alone", input: { deliveries: [], withheld: ["TOKEN", "OTHER"] } },
      { name: "from the environment", input: { deliveries: [env("a", "TOKEN", ["T"])], withheld: ["TOKEN"] } },
      { name: "from a file", input: { deliveries: [file("a", "/run/a b's", ["T", "U"])], withheld: [] } },
      {
        name: "several",
        input: {
          deliveries: [env("a", "TOKEN", ["T"]), file("b", "/run/b", ["B"]), file("c", "/run/c")],
          withheld: ["TOKEN", "OTHER"],
        },
      },
    ],
  },
  helper: {
    run: () => ({ command: ownedHelperCommand(shellQuote), script: OWNED_FS_HELPER_SCRIPT }),
    cases: [{ name: "the program and the command that runs it" }],
  },
};
