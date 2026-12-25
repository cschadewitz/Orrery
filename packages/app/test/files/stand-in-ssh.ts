/**
 * A program named `ssh` for the window test of remote files (#2537), so that an SSH profile can be
 * opened where no ssh server is. It is not ssh: it encrypts nothing and authenticates nobody. It
 * does what the app's tunnel reads from `ssh -v -W host:port` (`protocol/remote-access.ts`): records
 * a host key for the pin, says on stderr that the session began, and carries stdin and stdout to
 * that port. Everything on the app's side of it (the profile, its credential, the tunnel, the
 * stream transport) is the real thing.
 */
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const PROGRAM = `
const { appendFileSync, readFileSync, writeFileSync } = require("node:fs");
const { connect } = require("node:net");
const args = process.argv.slice(3);
const option = (name) => args.find((arg) => arg.startsWith(name + "="))?.slice(name.length + 1).replace(/^"|"$/g, "");
const [host, port] = args[args.indexOf("-W") + 1].split(":");
appendFileSync(process.argv[2], host + ":" + port + "\\n");
if (option("StrictHostKeyChecking") === "accept-new")
  writeFileSync(option("UserKnownHostsFile"), option("HostKeyAlias") + " ssh-ed25519 " +
    Buffer.concat([Buffer.from([0, 0, 0, 11]), Buffer.from("ssh-ed25519"), Buffer.from([0, 0, 0, 32]), Buffer.alloc(32, 1)]).toString("base64") + "\\n", { mode: 0o600 });
else readFileSync(option("UserKnownHostsFile"));
process.stderr.write("debug1: Server host key: ssh-ed25519 SHA256:c3RhbmQtaW4\\ndebug1: Entering interactive session.\\n");
const socket = connect(Number(port), host);
socket.on("error", () => process.exit(255));
socket.on("close", () => process.exit(0));
process.stdin.pipe(socket);
socket.pipe(process.stdout);
`;

/** Makes the program; put `bin` first on the app's PATH. `log` gets one line per connection. */
export function standInSsh(dir: string): { bin: string; log: string } {
  const bin = join(dir, "bin");
  const [program, log] = [join(dir, "stand-in-ssh.cjs"), join(dir, "ssh-connections.log")];
  mkdirSync(bin);
  writeFileSync(program, PROGRAM);
  writeFileSync(log, "");
  writeFileSync(join(bin, "ssh"), `#!/bin/sh\nexec "${process.execPath}" "${program}" "${log}" "$@"\n`, {
    mode: 0o755,
  });
  return { bin, log };
}
