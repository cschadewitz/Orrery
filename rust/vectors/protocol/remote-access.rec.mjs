// The ssh processes of a tunnel, what their output means, and the refusals people read.
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  classifySshFailure,
  commandArgs,
  commandNotFound,
  ConnectionProfileSchema,
  hopArgs,
  loginApprovalUrl,
  pinState,
  RemoteCommandRefused,
  sshOptionPath,
  tunnelHops,
  tunnelKeyIdentity,
  TunnelRefusal,
} from "../../../packages/protocol/src/remote-access.ts";

const PINS = "/pins/lab.known_hosts";
const lab = { id: "lab", name: "Lab", destination: "casey@lab.example" };
const refused = (run) => {
  try {
    return run();
  } catch (error) {
    return { refused: error.message, command: error instanceof RemoteCommandRefused };
  }
};
/** What `use` answers for pin files of these contents. */
const withPins = (files, use) => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-vectors-"));
  try {
    for (const [name, text] of Object.entries(files)) writeFileSync(join(dir, name), text);
    return use(join(dir, "pins"));
  } finally {
    rmSync(dir, { recursive: true });
  }
};

const CODES = [
  ["ssh-missing", "auth-failed", "host-key-changed", "host-key-missing", "pin-write-failed", "unreachable"],
  [
    "forward-failed",
    "timeout",
    "tailnet-unavailable",
    "tailnet-moved",
    "tailnet-offline",
    "approval-needed",
    "ssh-failed",
    "closed",
  ],
].flat();

const FAILURES = [
  "Permission denied (publickey).",
  "root@h: Permission denied, please try again.",
  "Too many authentication failures",
  "Received disconnect from 10.0.0.1 port 22:2: Too many authentication failures",
  "No more authentication methods to try.",
  "@@@@@@@@@\n@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @",
  "Host key verification failed.",
  "No ED25519 host key is known for lab and you have requested strict checking.",
  "ssh: Could not resolve hostname lab: Name or service not known",
  "ssh: connect to host lab port 22: Connection refused",
  "ssh: connect to host lab port 22: Connection timed out",
  "ssh: connect to host lab port 22: No route to host",
  "ssh: connect to host lab port 22: Network is unreachable",
  "Connection closed by 10.0.0.1 port 22",
  "Connection reset by peer",
  "kex_exchange_identification: Connection closed by remote host",
  "kex_exchange_identification: read: Connection reset by peer",
  "bind [127.0.0.1]:41999: Address already in use",
  "channel_setup_fwd_listener_tcpip: cannot listen to port: 41999",
  "Could not request local forwarding.",
  "channel 0: open failed: connect failed: Connection refused\nstdio forwarding failed",
  "command-line: line 0: Bad configuration option: x",
  'Load key "/k": bad permissions\nroot@h: Permission denied (publickey).',
  'Load key "/k": error in libcrypto',
  "ssh: connect to host lab port 22: Connection refused\nHost key verification failed.",
  "",
];

const ORIGINS = ["https://login.tailscale.com"];
const APPROVALS = [
  "# To authenticate, visit: https://login.tailscale.com/a/l1a2b3c4",
  "  # To authenticate, visit:   https://login.tailscale.com/a/x  ",
  "To authenticate, visit: https://login.tailscale.com/a/x",
  "https://login.tailscale.com/a/x",
  "# visit https://login.tailscale.com/a/x now",
  "# To authenticate, visit: http://login.tailscale.com/a/x",
  "# To authenticate, visit: https://login.tailscale.com.evil.example/a/x",
  "# To authenticate, visit: https://user:pass@login.tailscale.com/a/x",
  "# To authenticate, visit: https://login.tailscale.com@evil.example/a/x",
  "# To authenticate, visit: https://login.tailscale.com:8443/a/x",
  "# To authenticate, visit: https://login.tailscale.com:443/a/x",
  "# To authenticate, visit: https://LOGIN.tailscale.com/a/x?y=1#z",
  `# To authenticate, visit: https://login.tailscale.com/a/${"x".repeat(3000)}`,
  "# To authenticate, visit: https://login.tailscale.com/a/\u0007x",
  "# To authenticate, visit: https://",
  "debug1: Entering interactive session.",
];

export default {
  message: {
    run: (code) => new TunnelRefusal(code).message,
    cases: CODES.map((code) => ({ name: code, input: code })),
  },
  failure: { run: classifySshFailure, cases: FAILURES.map((said) => ({ name: said || "nothing", input: said })) },
  approval: {
    run: ({ line, origins }) => loginApprovalUrl(line, origins) ?? null,
    cases: [
      ...APPROVALS.map((line) => ({ name: line.slice(0, 80), input: { line, origins: ORIGINS } })),
      {
        name: "another control plane",
        input: {
          line: "# To authenticate, visit: https://hs.example/c/1",
          origins: [...ORIGINS, "https://hs.example"],
        },
      },
      { name: "no origins", input: { line: APPROVALS[0], origins: [] } },
    ],
  },
  path: {
    run: (path) => refused(() => sshOptionPath(path)),
    cases: ["/a b/known", "C:\\Users\\a\\pins", "/k/100%", '/a"b', "/a\nb", "/a\rb", ""].map((path) => ({
      name: JSON.stringify(path),
      input: path,
    })),
  },
  hops: {
    run: ({ profile, port, command }) => {
      const { jump, daemon } = tunnelHops(ConnectionProfileSchema.parse(profile), PINS, port);
      return {
        jump: jump ? hopArgs(jump) : null,
        daemon: hopArgs(daemon),
        command: refused(() => commandArgs(daemon, command)),
      };
    },
    cases: [
      { name: "defaults", input: { profile: lab, port: 0, command: ["orrery", "auth", "list", "--json"] } },
      {
        name: "everything",
        input: {
          profile: { ...lab, sshPort: 2200, identityFile: "/k/100%", remotePort: 7000 },
          port: 0,
          command: ["C:/Orrery/orrery.cmd", "auth", "revoke", "AbC_dEf-1234"],
        },
      },
      {
        name: "a jump host",
        input: {
          profile: { ...lab, sshPort: 2200, jump: { destination: "j@bastion", sshPort: 2022, identityFile: "/k/j" } },
          port: 41999,
          command: ["true"],
        },
      },
      {
        name: "a jump host with the defaults, no user, an IPv6 server",
        input: {
          profile: { ...lab, destination: "[::1]", jump: { destination: "bastion" } },
          port: 41999,
          command: [],
        },
      },
      ...[
        ["a b"],
        ["a;b"],
        ["$(x)"],
        ["%PATH%"],
        ["a\\b"],
        ["o=1"],
        ["é"],
        ["a\n"],
        ["-x", "@y", "a:b", "a,b", "a+b"],
      ].map((command) => ({ name: `command ${JSON.stringify(command)}`, input: { profile: lab, port: 0, command } })),
    ],
  },
  pins: {
    run: ({ files, jump }) => withPins(files, (pins) => [pinState(pins), tunnelKeyIdentity(pins, jump)]),
    cases: [
      { name: "none", input: { files: {}, jump: true } },
      { name: "one", input: { files: { pins: "orca-lab ssh-ed25519 AAAA\n" }, jump: false } }, // rename-keep: the ssh alias existing pins use
      { name: "enrolled and gone", input: { files: { "pins.enrolled": "" }, jump: false } },
      { name: "empty", input: { files: { pins: "" }, jump: false } },
      { name: "comments alone", input: { files: { pins: "# a b c\n\n" }, jump: false } },
      {
        name: "spaces and tabs",
        input: { files: { pins: "  h\tssh-rsa   BBBB  c d\r\nh ssh-ed25519 AAAA\r\n" }, jump: false },
      },
      { name: "repeated", input: { files: { pins: "a t K\nb t K\nc s K\n" }, jump: false } },
      { name: "short lines", input: { files: { pins: "a\nb t\n" }, jump: false } },
      { name: "a marker", input: { files: { pins: "@cert-authority * ssh-rsa BBBB\n" }, jump: false } },
      { name: "a jump host", input: { files: { pins: "a t K\n", "pins.jump": "j t L\n" }, jump: true } },
      { name: "an unpinned jump host", input: { files: { pins: "a t K\n" }, jump: true } },
    ],
  },
  missing: {
    run: ({ code, serverLines }) => commandNotFound({ code, stdout: "", serverLines }),
    cases: [
      { name: "sh", input: { code: 127, serverLines: ["sh: 1: orrery: not found"] } },
      { name: "sh saying nothing", input: { code: 127, serverLines: [] } },
      {
        name: "cmd",
        input: { code: 1, serverLines: ["'orrery' is not recognized as an internal or external command,"] },
      },
      {
        name: "PowerShell",
        input: { code: 1, serverLines: ["orrery : The term 'orrery' is not recognized as the name"] },
      },
      { name: "cmd without a code", input: { code: 9009, serverLines: [] } },
      { name: "a failure", input: { code: 1, serverLines: ["error: no such token"] } },
      { name: "a success", input: { code: 0, serverLines: ["x is not recognized"] } },
    ],
  },
};
