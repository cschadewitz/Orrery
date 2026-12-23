/** Stand-ins for the courier's tests (#1234, #1812), shared with the command line's and the app's. */
import { createHash } from "node:crypto";
import type { Readable } from "node:stream";
import {
  BUNDLE_REPOSITORY,
  bundleFileNames,
  COSIGN_PINS,
  COSIGN_VERSION,
  CourierRefused,
  SIGSTORE_TUF,
  TRUSTED_ROOT_FILE,
  TRUSTED_ROOT_PINS,
  WINDOWS_COSIGN_PIN,
  type CourierFetch,
} from "@orrery/protocol/server-courier";
import type { ServerOs } from "@orrery/protocol/server-setup";

const sha = (data: Buffer | string) => createHash("sha256").update(data).digest("hex");

/** Release vVERSION with a server bundle for `os`, and the pins that make its stand-in files good. */
export function fakeRelease(version: string, os: ServerOs = "linux") {
  const names = bundleFileNames(version, os);
  const files: Record<string, Buffer> = {
    [names[0]]: Buffer.from("archive bytes"),
    [names[1]]: Buffer.from('{"manifest":true}'),
    [names[2]]: Buffer.from('{"signature":true}'),
  };
  const trustedRoot = Buffer.from(
    JSON.stringify({ mediaType: "application/vnd.dev.sigstore.trustedroot+json;version=0.1" }),
  );
  const cosign = Buffer.from("cosign binary");
  const cosignPin = (os === "windows" ? WINDOWS_COSIGN_PIN : COSIGN_PINS.x86_64!) as { name: string; sha256: string };
  const token = os === "windows" ? "orrery-server-win-x64-run" : "orrery-server-run";

  /** A fake internet: the release record, its assets, cosign and Sigstore's TUF, with counts. */
  function internet(overrides: { record?: Record<string, unknown>; cosign?: Buffer; root?: Buffer } = {}) {
    const calls: string[] = [];
    const digests = names.map((name) => sha(files[name]!));
    const download = (name: string) => `https://github.com/${BUNDLE_REPOSITORY}/releases/download/v${version}/${name}`;
    const record = {
      draft: false,
      prerelease: false,
      tag_name: `v${version}`,
      body: `notes\n<!-- ${token}: 42 sha256:${digests[0]} sha256:${digests[1]} sha256:${digests[2]} -->`,
      assets: Object.entries(files).map(([name, data]) => ({
        name,
        digest: `sha256:${sha(data)}`,
        browser_download_url: download(name),
      })),
      ...overrides.record,
    };
    const signed = (value: unknown) => Buffer.from(JSON.stringify({ signed: value }));
    const target = { length: trustedRoot.length, hashes: { sha256: sha(trustedRoot) } };
    const routes = new Map<string, Buffer>([
      [
        `https://api.github.com/repos/${BUNDLE_REPOSITORY}/releases/tags/v${version}`,
        Buffer.from(JSON.stringify(record)),
      ],
      ...Object.entries(files).map(([name, data]) => [download(name), data] as [string, Buffer]),
      [
        `https://github.com/sigstore/cosign/releases/download/${COSIGN_VERSION}/${cosignPin.name}`,
        overrides.cosign ?? cosign,
      ],
      [`${SIGSTORE_TUF}/timestamp.json`, signed({ meta: { "snapshot.json": { version: 7 } } })],
      [`${SIGSTORE_TUF}/7.snapshot.json`, signed({ meta: { "targets.json": { version: 3 } } })],
      [`${SIGSTORE_TUF}/3.targets.json`, signed({ targets: { [TRUSTED_ROOT_FILE]: target } })],
      [`${SIGSTORE_TUF}/targets/${sha(trustedRoot)}.${TRUSTED_ROOT_FILE}`, overrides.root ?? trustedRoot],
    ]);
    const get: CourierFetch = (url, limit) => {
      calls.push(url);
      const data = routes.get(url);
      if (!data) return Promise.reject(new Error(`404 ${url}`));
      if (data.length > limit) return Promise.reject(new CourierRefused("too big"));
      return Promise.resolve(data);
    };
    return { get, calls };
  }

  /** The stand-in cosign and trusted root cannot match the real pins, so `run` has their own. */
  async function withPins<T>(run: () => Promise<T>, root = trustedRoot): Promise<T> {
    const real = cosignPin.sha256;
    const roots = TRUSTED_ROOT_PINS as string[];
    const realRoots = [...roots];
    cosignPin.sha256 = sha(cosign);
    roots.splice(0, roots.length, sha(root));
    try {
      return await run();
    } finally {
      cosignPin.sha256 = real;
      roots.splice(0, roots.length, ...realRoots);
    }
  }

  return { names, files, internet, withPins };
}

/**
 * A Windows server as the courier sees it: each `-EncodedCommand` is decoded, its program read off
 * standard input as the bootstrap does, and acted out on `files` and `directories`. `fail` names
 * a word of the program that is to exit 1.
 */
export function windowsCourierHost(options: { corrupt?: boolean; fail?: string; path?: string } = {}) {
  const home = "C:\\Users\\casey\\AppData\\Local";
  const commands: string[][] = [];
  const programs: string[] = [];
  const files = new Map<string, Buffer>();
  const directories = new Set<string>();
  const exec = async (command: readonly string[], _timeoutMs?: number, input?: string | Readable) => {
    commands.push([...command]);
    const chunks: Buffer[] = [];
    try {
      for await (const chunk of input as Readable) chunks.push(Buffer.from(chunk as Buffer));
    } catch {
      // As `SshTunnel.exec`: input that fails stops ssh.
      return { code: 255, stdout: "", serverLines: [] };
    }
    const sent = Buffer.concat(chunks);
    const bootstrap = Buffer.from(command.at(-1)!, "base64").toString("utf16le");
    const length = Number(/byte\[\] (\d+)/.exec(bootstrap)![1]);
    const program = sent.subarray(0, length).toString("utf8");
    programs.push(program);
    const answer = (code: number, line = "") => ({ code, stdout: line && `${line}\r\n`, serverLines: [] });
    if (options.fail && program.includes(options.fail)) return answer(1);
    const dir = `${home}\\orrery-courier\\${/\$parent '([0-9a-f]{32})'/.exec(program)![1]}`;
    if (program.includes("CreateDirectory($dir,")) {
      directories.add(dir);
      return answer(0, `orrery-courier: ${options.path ?? dir}`);
    }
    if (program.includes("::Delete(")) {
      directories.delete(dir);
      for (const path of files.keys()) if (path.startsWith(`${dir}\\`)) files.delete(path);
      return answer(0);
    }
    const path = `${dir}\\${/\(Join-Path \$dir '([^']+)'\)/.exec(program)![1]}`;
    if (program.includes("Get-FileHash")) return answer(0, `orrery-courier: ${sha(files.get(path)!)}`);
    const size = Number(/\[long\](\d+)/.exec(program)![1]);
    files.set(path, options.corrupt ? Buffer.from("x") : sent.subarray(length, length + size));
    return answer(sent.length - length < size ? 1 : 0);
  };
  const upload = () => Promise.reject(new Error("Windows OpenSSH has no cp"));
  return { home, commands, programs, files, directories, exec, transport: { exec, upload } };
}
