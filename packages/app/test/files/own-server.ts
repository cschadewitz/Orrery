/**
 * A machine with Orrery on it (#2540): a real `orrery serve` with a workspace, and the real `orrery`
 * beside it for the app to run over ssh (`stand-in-ssh.ts`). It can be updated: started again, on the
 * same port and the same files, with the `remote-files` flag on, as a release that has it would be.
 *
 * Needs `pnpm run build`.
 */
import { spawn } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createServer, type AddressInfo } from "node:net";
import { fileURLToPath } from "node:url";
import { noisePng } from "./media.js";

const CLI = fileURLToPath(new URL("../../../cli/dist/main.js", import.meta.url));
const WORKFLOW = `
id: gated
name: gated
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Ship it?", options: [ship] }
  shipped: { type: end }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped }
`;

export interface ListedCredential {
  id: string;
  principal: string;
  label?: string;
  revokedAt?: string;
  filePermissions?: string[];
}

export class OwnServer {
  port = 0;
  /** `plot.png` in the workspace. */
  readonly picture = noisePng(300, 200);
  /** `orrery` there: what a profile names as its server command. */
  readonly command: string;
  readonly config: string;
  private readonly flags: string;
  private stopping: () => Promise<void> = async () => undefined;

  /** `dir` is a folder for it to make. */
  constructor(private readonly dir: string) {
    mkdirSync(join(dir, "project"), { recursive: true });
    this.config = join(dir, "project", "orrery.config.yaml");
    this.command = join(dir, "orrery");
    this.flags = join(dir, "flags");
    writeFileSync(join(dir, "project", "flow.yaml"), WORKFLOW);
    writeFileSync(join(dir, "project", "plot.png"), this.picture);
    writeFileSync(
      this.config,
      JSON.stringify({
        version: 1,
        workflows: ["flow.yaml"],
        templates: [],
        agents: [],
        workspace: { provider: "local" },
        humanInput: { mode: "pause" },
      }),
    );
    this.commandHasFlag(false);
    // The environment of an ssh session is its own, not the daemon's.
    writeFileSync(
      this.command,
      `#!/bin/sh\nHOME="${dir}" XDG_CACHE_HOME="${dir}/cache" ORRERY_INCUBATING="$(cat "${this.flags}")" exec "${process.execPath}" "${CLI}" "$@"\n`,
      { mode: 0o755 },
    );
  }

  /** Whether `orrery` in an ssh session there has the flag. */
  commandHasFlag(on: boolean): void {
    writeFileSync(this.flags, on ? "remote-files" : "");
  }

  async start(remoteFiles: boolean): Promise<void> {
    await this.stop();
    this.port ||= await freePort();
    this.commandHasFlag(remoteFiles);
    // Not through `command`, so that a runner of the conformance suites can choose the daemon by its environment.
    const main = spawn(process.execPath, [CLI, "serve", "--port", String(this.port), "--config", this.config], {
      cwd: join(this.dir, "project"),
      env: {
        ...process.env,
        HOME: this.dir,
        XDG_CACHE_HOME: join(this.dir, "cache"),
        ORRERY_INCUBATING: remoteFiles ? "remote-files" : "",
      },
      stdio: ["ignore", "pipe", "pipe"],
    });
    const exited = new Promise<void>((resolve) => main.once("exit", () => resolve()));
    this.stopping = async () => {
      main.kill("SIGTERM");
      const late = setTimeout(() => main.kill("SIGKILL"), 10_000);
      await exited;
      clearTimeout(late);
    };
    await new Promise<void>((resolve, reject) => {
      let output = "";
      const read = (chunk: Buffer) => {
        output += chunk.toString();
        if (/listening on http/.test(output)) resolve();
      };
      main.stdout.on("data", read);
      main.stderr.on("data", read);
      main.once("error", reject);
      main.once("exit", (code) => reject(new Error(`serve exited with ${code}: ${output}`)));
    });
  }

  async stop(): Promise<void> {
    const { stopping } = this;
    this.stopping = async () => undefined;
    await stopping();
  }

  /** What `auth/credentials.json` holds: every credential issued here but the daemon's own. */
  credentials(): ListedCredential[] {
    const file = JSON.parse(readFileSync(join(this.dir, "project", "auth", "credentials.json"), "utf8")) as {
      credentials: ListedCredential[];
    };
    return file.credentials.filter(({ principal }) => principal.startsWith("desktop-"));
  }
}

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const probe = createServer();
    probe.once("error", reject);
    probe.listen(0, "127.0.0.1", () => {
      const { port } = probe.address() as AddressInfo;
      probe.close(() => resolve(port));
    });
  });
}
