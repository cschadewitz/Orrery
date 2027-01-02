/**
 * Installing and signing in agents on a Windows server (#2414), in the real Windows PowerShell.
 * The first suite's "server" is a temporary profile on this Windows machine: every command runs
 * here as Windows OpenSSH would run it, so `tools/deploy/orrery-host-agents.ps1` really unpacks,
 * checks access lists, reports and runs the agent's sign-in. The agent is a stand-in program at the
 * pinned agent's path. The second suite, asked for only by the SSH tunnel check's last step, puts
 * the real pinned agents on the published server that step set up, over a real Windows sshd.
 */
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import {
  copyFileSync,
  existsSync,
  linkSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Readable } from "node:stream";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";
import { afterAll, afterEach, beforeAll, describe, expect, it } from "vitest";
import type { HostAgentPackage } from "../src/host-agents-lock.js";
import { ConnectionProfileSchema, type RemoteCommandExit, SshTunnel } from "../src/remote-access.js";
import {
  HOST_AGENTS,
  hostAgentEntry,
  hostAgentsProgram,
  hostAgentStatus,
  installHostAgent,
  prepareHostAgent,
  type PreparedHostAgent,
  signInHostAgent,
  type HostAgentLoginPrompt,
  type HostAgentStream,
  type HostAgentTransport,
} from "../src/server-agents.js";
import { httpsFetch } from "../src/server-courier.js";

const scripts = fileURLToPath(new URL("../../../tools/deploy/", import.meta.url));
const windows = process.platform === "win32";
/**
 * This environment as an ssh session's: without the module path a PowerShell 7 above this process
 * (a runner's own shell) leaves in it, from which Windows PowerShell loads modules it cannot run.
 */
const inherited = Object.fromEntries(
  Object.entries(process.env).filter(([name]) => name.toLowerCase() !== "psmodulepath"),
);
const powershell = (script: string) =>
  execFileSync("powershell", ["-NoProfile", "-NonInteractive", "-Command", `$ErrorActionPreference='Stop';${script}`], {
    encoding: "utf8",
    env: inherited,
  });
/** Who owns `path`, and each account its access list names. */
const access = (path: string) => {
  const [owner, ...others] = powershell(
    `$acl=Get-Acl -LiteralPath '${path}';$sid=[Security.Principal.SecurityIdentifier];$acl.GetOwner($sid).Value;$acl.GetAccessRules($true,$true,$sid)|ForEach-Object{$_.IdentityReference.Value}`,
  )
    .trim()
    .split(/\r?\n/);
  return { owner, others: [...new Set(others)].sort() };
};

/** A package member: its path, and its bytes, or `null` for a link. */
type Member = [string, string | Buffer | null];

/** An npm-style tarball, written here so that any member name can be. */
function tarball(members: Member[]): Buffer {
  const blocks: Buffer[] = [];
  for (const [name, content] of members) {
    const data = Buffer.from(content ?? "");
    const header = Buffer.alloc(512);
    header.write(name, 0, 100);
    header.write("0000644\0", 100);
    header.write("0000000\0", 108);
    header.write("0000000\0", 116);
    header.write(`${data.length.toString(8).padStart(11, "0")}\0`, 124);
    header.write("00000000000\0", 136);
    header.write("        ", 148);
    header.write(content === null ? "2" : "0", 156);
    if (content === null) header.write("C:\\Windows\\win.ini", 157);
    header.write("ustar\0" + "00", 257);
    const sum = header.reduce((total, byte) => total + byte, 0);
    header.write(`${sum.toString(8).padStart(6, "0")}\0 `, 148);
    blocks.push(header, data, Buffer.alloc((512 - (data.length % 512)) % 512));
  }
  return gzipSync(Buffer.concat([...blocks, Buffer.alloc(1024)]));
}

/**
 * A stand-in agent. `login --device-code` prints GitHub's prompt and signs Copilot's profile in;
 * `login status` answers as Codex does, naming the account.
 */
const STAND_IN = `
using System; using System.IO;
static class Program {
  static int Main(string[] args) {
    string words = string.Join(" ", args);
    if (words == "login --device-code") {
      Console.WriteLine("! First copy your one-time code: ABCD-1234");
      Console.WriteLine("Then open https://evil.example/login/device or https://github.com/login/device in your browser.");
      File.WriteAllText(Path.Combine(Environment.GetEnvironmentVariable("COPILOT_HOME"), "config.json"),
        "// Written by Copilot\\n{\\"loggedInUsers\\":[{\\"host\\":\\"https://github.com\\",\\"login\\":\\"someone\\"}]}");
      return 0;
    }
    if (words == "login status") {
      Console.WriteLine("Logged in as someone");
      return File.Exists(Path.Combine(Environment.GetEnvironmentVariable("CODEX_HOME"), "auth.json")) ? 0 : 1;
    }
    return 3;
  }
}`;

const COPILOT = "node_modules/@github/copilot-win32-x64";
const CODEX = "node_modules/@openai/codex-win32-x64";

describe.skipIf(!windows)("agents on a Windows server, in Windows PowerShell", () => {
  let base = "";
  let agentExe: Buffer = Buffer.alloc(0);
  let user = "";
  beforeAll(() => {
    // The long form: a runner's TEMP can hold a short name (RUNNER~1), which no setup path has.
    base = mkdtempSync(join(realpathSync.native(tmpdir()), "orrery-agents-"));
    user = powershell("[Security.Principal.WindowsIdentity]::GetCurrent().User.Value").trim();
    const source = join(base, "agent.cs");
    writeFileSync(source, STAND_IN);
    powershell(
      `Add-Type -TypeDefinition ([IO.File]::ReadAllText('${source}')) -OutputAssembly '${join(base, "agent.exe")}' -OutputType ConsoleApplication`,
    );
    agentExe = readFileSync(join(base, "agent.exe"));
  }, 120_000);
  afterAll(() => rmSync(base, { recursive: true, force: true }));
  const homes: string[] = [];
  afterEach(() => {
    for (const dir of homes.splice(0)) rmSync(dir, { recursive: true, force: true });
  });

  /** A profile closed to other accounts, as Windows makes one, with Orrery set up in it. */
  function server(options: { setUp?: boolean } = {}) {
    const home = mkdtempSync(join(base, "h"));
    homes.push(home);
    execFileSync("icacls", [
      home,
      "/inheritance:r",
      "/grant",
      `*${user}:(OI)(CI)F`,
      "*S-1-5-18:(OI)(CI)F",
      "*S-1-5-32-544:(OI)(CI)F",
    ]);
    const local = join(home, "AppData", "Local");
    const root = join(local, "orrery-server");
    mkdirSync(local, { recursive: true });
    if (options.setUp !== false) {
      const runtime = join(root, "releases", "v0.10.0", "runtime");
      mkdirSync(runtime, { recursive: true });
      writeFileSync(join(root, ".orrery-setup.json"), "{}");
      writeFileSync(join(root, "current.txt"), "v0.10.0\r\n");
      writeFileSync(join(runtime, "node.exe"), "the release's own node");
    }
    const env = { ...inherited, USERPROFILE: home, LOCALAPPDATA: local };
    const start = (command: readonly string[], input?: string | Readable) => {
      // Standard input as Windows OpenSSH's sshd makes it: a pipe opened for overlapped reads.
      const child = spawn(command[0]!, command.slice(1), {
        cwd: home,
        env,
        stdio: ["overlapped", "pipe", "pipe"],
      });
      child.stdin.on("error", () => undefined);
      if (typeof input === "object") input.pipe(child.stdin);
      else child.stdin.end(input);
      return child;
    };
    const transport: HostAgentTransport = {
      exec: (command, _timeout, input) =>
        new Promise((resolve, reject) => {
          const child = start(command, input);
          let stdout = "";
          child.stdout.on("data", (chunk: Buffer) => (stdout += chunk.toString()));
          child.stderr.resume();
          child.once("error", reject);
          child.once("close", (code) => resolve({ code: code ?? 255, stdout }));
        }),
      upload: (path, remotePath) => {
        copyFileSync(path, remotePath);
        return Promise.resolve();
      },
    };
    const stream: HostAgentStream = (command, onLine, input) => {
      const child = start(command, input);
      const exit = new Promise<RemoteCommandExit>((resolve) => {
        let out = "";
        child.stdout.on("data", (chunk: Buffer) => (out += chunk.toString()));
        child.stderr.resume();
        child.once("close", (code) => {
          for (const line of out.split("\n")) if (line) onLine("stdout", line);
          resolve({ kind: "exited", code: code ?? 255 });
        });
      });
      return { exit, kill: () => child.kill() };
    };
    return { home, root, transport, stream };
  }

  /** A stand-in for `id` as its pinned package, and the program whose lock pins exactly it. */
  function stand(id: "copilot" | "codex", members?: Member[], entryLimit?: number) {
    const path = id === "copilot" ? COPILOT : CODEX;
    const version = HOST_AGENTS[id]!.version;
    const binary = HOST_AGENTS[id]!.binary.windows.slice(path.length + 1);
    const bytes = tarball(
      members ?? [
        [`package/${binary}`, agentExe],
        ["package/package.json", "{}"],
      ],
    );
    const integrity = `sha512-${createHash("sha512").update(bytes).digest("base64")}`;
    const packages: HostAgentPackage[] = [{ path, version, tarball: "https://registry.example/a.tgz", integrity }];
    const lock = JSON.stringify({
      schema: "orrery-host-agents-lock/1",
      platform: "win-x64",
      agents: { [id]: { version, packages } },
    });
    const program = hostAgentsProgram(scripts, "windows", {
      lock,
      ...(entryLimit === undefined ? {} : { entryLimit }),
    });
    return { id, packages, bytes, program };
  }

  async function install(
    host: ReturnType<typeof server>,
    made: ReturnType<typeof stand>,
    program = made.program,
    change?: (prepared: PreparedHostAgent) => void,
  ) {
    const prepared = await prepareHostAgent(made.id, {
      os: "windows",
      fetch: () => Promise.resolve(made.bytes),
      cacheDir: join(host.home, "cache"),
      packages: made.packages,
    });
    try {
      change?.(prepared);
      return await installHostAgent(host.transport, prepared, program);
    } finally {
      rmSync(prepared.dir, { recursive: true, force: true });
    }
  }
  /** What is under an agent's directory besides its profile and lock. */
  const installs = (host: ReturnType<typeof server>, id: string) => {
    const dir = join(host.root, "agents", id);
    return existsSync(dir) ? readdirSync(dir).filter((name) => name !== "home" && name !== ".install.lock") : [];
  };

  it("installs the pinned package once, signs it in with a code, and prints no credential", async () => {
    const host = server();
    const made = stand("copilot");
    expect(await hostAgentStatus(host.transport, made.program)).toEqual([
      { agent: "copilot", versions: [], others: [], signedIn: "no" },
    ]);
    await expect(signInHostAgent(host.stream, "copilot", made.program, () => {})).rejects.toThrow(/not installed/);
    const first = await install(host, made);
    const dir = join(host.root, "agents", "copilot", "1.0.114");
    const home = join(host.root, "agents", "copilot", "home");
    expect(first).toEqual({
      agent: "copilot",
      version: "1.0.114",
      result: "changed",
      dir,
      home,
      binary: join(dir, "files", "node_modules", "@github", "copilot-win32-x64", "copilot.exe"),
    });
    expect(readFileSync(first.binary).equals(agentExe)).toBe(true);
    // It needs no Node of its own; the courier's directory is gone.
    expect(readdirSync(dir).sort()).toEqual(["files", "install.json"]);
    expect(readdirSync(join(host.home, "AppData", "Local", "orrery-courier"))).toEqual([]);
    // Its profile is the account's own, for no other account.
    expect(access(home)).toEqual({ owner: user, others: [user, "S-1-5-18", "S-1-5-32-544"].sort() });
    expect((await install(host, made)).result).toBe("ok");

    const status = async () => (await hostAgentStatus(host.transport, made.program))[0]!;
    expect(await status()).toEqual({
      agent: "copilot",
      versions: ["1.0.114"],
      others: [],
      signedIn: "no",
      entry: hostAgentEntry("copilot", host.root),
    });
    // A file elsewhere, Administrators' own, that the profile also names: signing in leaves its owner alone.
    const elsewhere = join(host.home, "elsewhere.txt");
    writeFileSync(elsewhere, "not the profile's");
    execFileSync("icacls", [elsewhere, "/setowner", "*S-1-5-32-544"]);
    linkSync(elsewhere, join(home, "linked.txt"));
    const prompts: HostAgentLoginPrompt[] = [];
    await signInHostAgent(host.stream, "copilot", made.program, (prompt) => prompts.push(prompt));
    expect(prompts.at(-1)).toEqual({ url: "https://github.com/login/device", code: "ABCD-1234" });
    const signedIn = await status();
    expect(signedIn.signedIn).toBe("yes");
    expect(JSON.stringify(signedIn)).not.toContain("someone");
    // What the agent wrote is the account's own too: Copilot is opened on no other profile.
    expect(access(join(home, "config.json")).owner).toBe(user);
    expect(access(elsewhere).owner).toBe("S-1-5-32-544");
  }, 180_000);

  it("gives an agent that runs on Node the release's node.exe, at a path an update does not change", async () => {
    const host = server();
    const made = stand("codex");
    const installed = await install(host, made);
    const entry = hostAgentEntry("codex", host.root);
    expect(entry.command).toBe(join(installed.dir, "runtime", "node.exe"));
    expect(readFileSync(entry.command, "utf8")).toBe("the release's own node");
    // Another release selected, and the old one gone: the install stands.
    writeFileSync(join(host.root, "current.txt"), "v0.10.1\r\n");
    rmSync(join(host.root, "releases", "v0.10.0"), { recursive: true });
    const status = async () => (await hostAgentStatus(host.transport, made.program))[0]!;
    expect(await status()).toMatchObject({ versions: ["0.180.0"], signedIn: "no", entry });
    writeFileSync(join(installed.home, "auth.json"), '{"token":"x"}');
    const signedIn = await status();
    expect(signedIn.signedIn).toBe("yes");
    expect(JSON.stringify(signedIn)).not.toContain("someone");
  }, 120_000);

  it("installs only what the lock pins, whatever was carried", async () => {
    const host = server();
    const pinned = stand("copilot");
    const other = stand("copilot", [["package/copilot.exe", "another build"]]);
    // Carried and consistent with its own list, but not the lock's package.
    await expect(install(host, other, pinned.program)).rejects.toThrow(/not exactly the packages this Orrery pins/);
    // Listed as the lock's package, but other bytes.
    await expect(
      install(host, pinned, pinned.program, ({ pkg }) => {
        const file = pkg.files.find(({ name }) => name === "000.tgz")!;
        writeFileSync(file.path, other.bytes);
        file.size = other.bytes.length;
        file.sha256 = createHash("sha256").update(other.bytes).digest("hex");
      }),
    ).rejects.toThrow(/does not match its pinned integrity/);
    expect(existsSync(join(host.root, "agents"))).toBe(false);
  }, 120_000);

  it.each<[string, Member[], RegExp]>([
    ["a link", [["package/ini", null]], /link or special file/],
    ["a path that climbs out", [["package/../escape.js", "x"]], /not plain/],
    ["a path with a dot component", [["package/lib/./x.js", "x"]], /not plain/],
    ["a path with a backslash", [["package/lib\\..\\..\\x.js", "x"]], /not plain/],
    ["a named stream", [["package/x.js:hidden", "x"]], /not plain/],
    ["a device's name", [["package/lib/NUL.js", "x"]], /not plain/],
    ["a name Windows would shorten", [["package/x.js.", "x"]], /not plain/],
    ["a second top directory", [["other/x.js", "x"]], /not one package directory/],
    [
      "one path twice, in another case",
      [
        ["package/x.js", "1"],
        ["package/X.js", "2"],
      ],
      /twice/,
    ],
  ])(
    "refuses a package holding %s, and leaves no install behind",
    async (_, extra, error) => {
      const host = server();
      await expect(install(host, stand("copilot", [["package/copilot.exe", agentExe], ...extra]))).rejects.toThrow(
        error,
      );
      expect(installs(host, "copilot")).toEqual([]);
      expect(existsSync(join(host.root, "agents", "copilot", "escape.js"))).toBe(false);
    },
    60_000,
  );

  it("refuses more entries than the limit, or a package without the agent", async () => {
    const host = server();
    const many = Array.from({ length: 5 }, (_, i): Member => [`package/f${i}`, ""]);
    await expect(install(host, stand("copilot", many, 4))).rejects.toThrow(/more than 4 entries/);
    await expect(install(host, stand("copilot", many))).rejects.toThrow(/has no executable/);
    expect(installs(host, "copilot")).toEqual([]);
  }, 60_000);

  it("never runs, reports or reuses an install that changed, and replaces none", async () => {
    const host = server();
    const made = stand("copilot");
    const { binary, dir } = await install(host, made);
    const other = stand("copilot", [["package/copilot.exe", "another build"]]);
    await expect(install(host, other)).rejects.toThrow(/another install of copilot 1\.0\.114/);
    expect(readFileSync(binary).equals(agentExe)).toBe(true);
    for (const change of [
      () => writeFileSync(join(dir, "files", "added.dll"), "x"),
      () => {
        rmSync(join(dir, "files", "added.dll"));
        writeFileSync(binary, "swapped");
      },
    ]) {
      change();
      expect((await hostAgentStatus(host.transport, made.program))[0]).toMatchObject({
        versions: [],
        problem: expect.stringMatching(/has changed/),
      });
      await expect(signInHostAgent(host.stream, "copilot", made.program, () => {})).rejects.toThrow(/has changed/);
      await expect(install(host, made)).rejects.toThrow(/another install of copilot 1\.0\.114/);
    }
    expect(readFileSync(binary, "utf8")).toBe("swapped");
  }, 180_000);

  it("never overlaps installs of one agent, and leaves a directory it did not make alone", async () => {
    const host = server();
    const made = stand("copilot");
    const kept = join(host.root, "agents", "copilot", ".staging-interrupted");
    mkdirSync(kept, { recursive: true });
    writeFileSync(join(kept, "keep"), "not Orrery's to remove");
    const lock = join(host.root, "agents", "copilot", ".install.lock");
    const holder = spawn(
      "powershell",
      [
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        `$f=[IO.File]::Open('${lock}','OpenOrCreate','ReadWrite','None');[Console]::Out.WriteLine('held');Start-Sleep 60`,
      ],
      { stdio: ["ignore", "pipe", "ignore"] },
    );
    const gone = new Promise((resolve) => holder.once("close", resolve));
    await new Promise((resolve) => holder.stdout.once("data", resolve));
    try {
      await expect(install(host, made)).rejects.toThrow(/Another install of copilot is running/);
      expect(installs(host, "copilot")).toEqual([".staging-interrupted"]);
    } finally {
      holder.kill();
      await gone;
    }
    expect((await install(host, made)).result).toBe("changed");
    expect(installs(host, "copilot").sort()).toEqual([".staging-interrupted", "1.0.114"]);
    expect(readFileSync(join(kept, "keep"), "utf8")).toBe("not Orrery's to remove");
  }, 120_000);

  it("refuses a directory other accounts can change, a junction, and a machine that is not set up", async () => {
    const made = stand("copilot");
    await expect(install(server({ setUp: false }), made)).rejects.toThrow(/not an Orrery server yet/);

    const open = server();
    execFileSync("icacls", [open.root, "/grant", "*S-1-5-32-545:(OI)(CI)M"]);
    await expect(install(open, made)).rejects.toThrow(/can be changed by other accounts/);
    expect(existsSync(join(open.root, "agents"))).toBe(false);

    const linked = server();
    const elsewhere = join(linked.home, "elsewhere");
    mkdirSync(elsewhere);
    symlinkSync(elsewhere, join(linked.root, "agents"), "junction");
    await expect(install(linked, made)).rejects.toThrow(/not a directory of the Orrery server's own/);
    expect(readdirSync(elsewhere)).toEqual([]);

    // Readable by others is enough to refuse the profile that holds the sign-in.
    const read = server();
    const { home } = await install(read, made);
    execFileSync("icacls", [home, "/grant", "*S-1-5-32-545:(OI)(CI)R"]);
    await expect(signInHostAgent(read.stream, "copilot", made.program, () => {})).rejects.toThrow(
      /open to other accounts/,
    );
  }, 180_000);
});

const live = process.env.ORRERY_SSH_TUNNEL_TEST
  ? (JSON.parse(process.env.ORRERY_SSH_TUNNEL_TEST) as { destination: string; sshPort?: number; identity: string })
  : undefined;

describe.skipIf(!live || !windows || !process.env.ORRERY_PUSHED_SETUP_VERSION)(
  "the pinned agents on a published Windows server, over a real sshd",
  () => {
    let dir = "";
    let tunnel: SshTunnel;
    const program = hostAgentsProgram(scripts, "windows");
    beforeAll(async () => {
      dir = mkdtempSync(join(tmpdir(), "orrery-agents-live-"));
      tunnel = new SshTunnel({
        profile: ConnectionProfileSchema.parse({
          id: "winagents",
          name: "Windows agents",
          destination: live!.destination,
          ...(live!.sshPort ? { sshPort: live!.sshPort } : {}),
          identityFile: live!.identity,
          remotePort: 6722,
        }),
        knownHostsFile: join(dir, "winagents"),
      });
      await tunnel.open();
    }, 60_000);
    afterAll(async () => {
      await tunnel?.close();
      rmSync(dir, { recursive: true, force: true });
    });

    /** The first answer of the configured agent to ACP's `initialize`: its program and packages work. */
    const initialize = (id: string, root: string) =>
      new Promise<string>((resolve, reject) => {
        const entry = hostAgentEntry(id, root);
        const child = spawn(entry.command, entry.args, { env: { ...process.env, ...entry.env } });
        let out = "";
        let err = "";
        const timer = setTimeout(() => child.kill(), 60_000);
        child.stderr.on("data", (chunk: Buffer) => (err += chunk.toString()));
        child.stdout.on("data", (chunk: Buffer) => {
          out += chunk.toString();
          if (out.includes("\n")) child.kill();
        });
        child.once("error", reject);
        child.once("close", () => {
          clearTimeout(timer);
          if (out.includes("\n")) resolve(out.slice(0, out.indexOf("\n")));
          else reject(new Error(`${id} did not answer: ${err.slice(0, 2000)}`));
        });
        child.stdin.on("error", () => undefined);
        child.stdin.write(
          `${JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: 1, clientCapabilities: {} } })}\n`,
        );
      });

    it.each(Object.keys(HOST_AGENTS))(
      "installs %s from the pinned packages, and its agents: entry runs",
      async (id) => {
        const prepared = await prepareHostAgent(id, { os: "windows", fetch: httpsFetch, cacheDir: join(dir, "cache") });
        let installed;
        try {
          installed = await installHostAgent(tunnel, prepared, program);
        } finally {
          rmSync(prepared.dir, { recursive: true, force: true });
        }
        expect(installed).toMatchObject({ agent: id, version: HOST_AGENTS[id]!.version, result: "changed" });
        const version = execFileSync(installed.binary, ["--version"], {
          encoding: "utf8",
          env: { ...process.env, ...hostAgentEntry(id, join(process.env.LOCALAPPDATA!, "orrery-server")).env },
        });
        // Claude Code numbers its own build; the pinned version is its adapter's.
        expect(version).toContain(id === "claude" ? "Claude Code" : HOST_AGENTS[id]!.version);
        const root = join(process.env.LOCALAPPDATA!, "orrery-server");
        expect(JSON.parse(await initialize(id, root))).toMatchObject({ id: 1, result: { protocolVersion: 1 } });
        const status = (await hostAgentStatus(tunnel, program)).find((item) => item.agent === id);
        expect(status).toMatchObject({
          versions: [HOST_AGENTS[id]!.version],
          signedIn: id === "claude" ? "unknown" : "no",
        });
        expect(status).not.toHaveProperty("problem");
      },
      600_000,
    );

    // As far as anyone without an account can go: the agent asks its service for a code and shows
    // it, with no terminal there. Nobody approves it, and the sign-in is then cancelled.
    it.each(Object.keys(HOST_AGENTS).filter((id) => HOST_AGENTS[id]!.signIn === "device-code"))(
      "gets %s's sign-in page and code from its own sign-in there",
      async (id) => {
        const controller = new AbortController();
        const prompts: HostAgentLoginPrompt[] = [];
        // What the agent said itself: its service may refuse it a code, and only it says why.
        const said: string[] = [];
        const running = signInHostAgent(
          (command, onLine, input) =>
            tunnel.execStreaming(
              command,
              (from, line) => {
                said.push(line);
                onLine(from, line);
              },
              input,
            ),
          id,
          program,
          (prompt) => {
            prompts.push(prompt);
            if (prompt.url && prompt.code) controller.abort();
          },
          120_000,
          controller.signal,
        );
        const ended = await running.then(
          () => "signed in",
          (error: Error) => error.message,
        );
        expect(ended, said.join("\n")).toMatch(/sign-in was cancelled/);
        expect(HOST_AGENTS[id]!.loginOrigins).toContain(new URL(prompts.at(-1)!.url!).origin);
      },
      180_000,
    );
  },
);
