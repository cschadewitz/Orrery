/**
 * Carry a signed server bundle to a host that cannot fetch it (#1234), Node-only like
 * `server-setup`: a tailnet host with no internet access, or one blocked from GitHub or Sigstore.
 *
 * The client is a courier, not a verifier the host trusts: it fetches exactly what the host would
 * have fetched (the release's three bundle files, the pinned cosign for the host, and Sigstore's
 * trusted root), checks what it can (the release record's digests, cosign's pinned digest, the
 * trusted root's digest from Sigstore's TUF targets), caches them, and sends them over the
 * profile's pinned ssh into a scratch directory. `orrery-server-setup.py --bundle <dir>` then
 * verifies the signature on the host as it always does, with the pushed cosign (checked against
 * the same pin) and the pushed trusted root (`tools/deploy/orrery-release.py`, `PUSHED_TRUSTED_ROOT`).
 *
 * The trusted root is the one thing the host takes on the client's word: the TUF metadata that
 * names it is read over TLS but its signatures are not checked here. That is no more than the
 * same client could do with the ssh login it pushes through, which already runs anything as that
 * account; it is still recorded in the setup's steps as pushed.
 *
 * A Windows server (#1812) gets its own release's three files and cosign for Windows, sent the
 * same way into a directory under its account's `%LOCALAPPDATA%`; `orrery-server-setup.ps1 -Bundle
 * <dir> -OfflineBundle` verifies them there. Windows OpenSSH has no `cp` or `sha256sum`, so each
 * step is a short Windows PowerShell program, and a file is that program's standard input.
 *
 * Behind the experimental `tailnet-hosts` flag: nothing calls it while the flag is off.
 */
import { createHash, randomBytes } from "node:crypto";
import {
  createReadStream,
  existsSync,
  mkdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import type { Readable } from "node:stream";
import type { ServerOs } from "./server-setup.js";
import { runWindowsProgram } from "./windows-remote.js";

/** Must match `BUNDLE_REPOSITORY` in tools/deploy/orrery-release.py (a test reads it). */
export const BUNDLE_REPOSITORY = "cschadewitz/Orrery";
/** Must match `COSIGN_VERSION` and `COSIGN_SHA256` in tools/deploy/orrery-release.py. */
export const COSIGN_VERSION = "v3.1.4";
export const COSIGN_PINS: Readonly<Record<string, { name: string; sha256: string }>> = {
  x86_64: { name: "cosign-linux-amd64", sha256: "424e2c97d0b45fd7a6b608a87f090f35633f4c23ece5f092d48bba11aaf4bbfa" },
  aarch64: { name: "cosign-linux-arm64", sha256: "ade83b7aac62e131cacfe96d958948b2150cc9efec46a570a2649b8e27dedad2" },
};
/** Must match `$CosignName` and `$CosignSha256` in tools/deploy/orrery-server-setup.ps1. */
export const WINDOWS_COSIGN_PIN: Readonly<{ name: string; sha256: string }> = {
  name: "cosign-windows-amd64.exe",
  sha256: "cbe953787074611f1334cbf37dc1cf953995bb8c45398eb4fc7bb781d29c1f2a",
};
/** Must match `PUSHED_TRUSTED_ROOT` in tools/deploy/orrery-release.py. */
export const TRUSTED_ROOT_FILE = "trusted_root.json";
/**
 * The Sigstore trusted roots this release carries, by sha256: the host trusts a carried root only
 * by this pin (`TRUSTED_ROOT_SHA256` in tools/deploy/orrery-release.py, which must match), so the
 * client refuses to carry any other. A release adds the digest of a new root Sigstore publishes.
 */
export const TRUSTED_ROOT_PINS: readonly string[] = [
  "6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66",
];
/** Sigstore's public-good TUF repository, which cosign itself reads. */
export const SIGSTORE_TUF = "https://tuf-repo-cdn.sigstore.dev";

const VERSION = /^\d+\.\d+\.\d+(?:-(?:rc|beta|alpha)\.\d+)?$/;
const SHA256 = /^[0-9a-f]{64}$/;
/**
 * The token of the record each platform's release workflow writes in the release's notes once its
 * three files are attached (`server_token` in tools/deploy/release-attach.sh).
 */
const RECORD_TOKEN: Readonly<Record<ServerOs, string>> = {
  linux: "orrery-server-run",
  windows: "orrery-server-win-x64-run",
};
const recordPattern = (os: ServerOs) =>
  new RegExp(
    `<!-- ${RECORD_TOKEN[os]}: [0-9]+ sha256:([0-9a-f]{64}) sha256:([0-9a-f]{64}) sha256:([0-9a-f]{64}) -->`,
    "g",
  );

const LIMITS = {
  json: 4 << 20,
  archive: 512 << 20,
  small: 4 << 20,
  cosign: 256 << 20,
  trustedRoot: 1 << 20,
};

/** One file to carry: where it is cached here, and what it must hash to there. */
export interface CourierFile {
  /** The file name in the host's scratch directory (one remote word). */
  name: string;
  path: string;
  sha256: string;
  size: number;
}

export interface CourierPackage {
  version: string;
  /** The three bundle files, then cosign, then the trusted root. */
  files: CourierFile[];
}

/** HTTPS GET bounded to `limit` bytes. A test passes its own. */
export type CourierFetch = (url: string, limit: number, accept?: string) => Promise<Buffer>;

/** Thrown for anything that makes the package unusable: nothing is carried. */
export class CourierRefused extends Error {
  override readonly name = "CourierRefused";
}

/**
 * The release's three server bundle file names (`bundle_names` in orrery-release.py,
 * `Get-BundleNames` in orrery-server-setup.ps1).
 */
export function bundleFileNames(
  version: string,
  os: ServerOs = "linux",
): [archive: string, manifest: string, signature: string] {
  const stem = `orrery-server-${version}-${os === "windows" ? "win-x64" : "linux-x64"}`;
  return [
    `${stem}.${os === "windows" ? "zip" : "tar.xz"}`,
    `${stem}.manifest.json`,
    `${stem}.manifest.json.sigstore.json`,
  ];
}

export const httpsFetch: CourierFetch = async (url, limit, accept) => {
  if (!url.startsWith("https://")) throw new CourierRefused("Downloads must use HTTPS");
  const response = await fetch(url, {
    headers: { "user-agent": "orrery-courier", ...(accept ? { accept } : {}) },
    redirect: "follow",
    signal: AbortSignal.timeout(10 * 60_000),
  });
  if (!response.url.startsWith("https://")) throw new CourierRefused("Download redirected away from HTTPS");
  if (!response.ok || !response.body) throw new CourierRefused(`Download failed (${response.status}): ${url}`);
  const declared = Number(response.headers.get("content-length") ?? "0");
  if (declared > limit) throw new CourierRefused(`Download exceeds ${limit} bytes: ${url}`);
  const chunks: Buffer[] = [];
  let total = 0;
  for await (const chunk of response.body as AsyncIterable<Uint8Array>) {
    total += chunk.length;
    if (total > limit) throw new CourierRefused(`Download exceeds ${limit} bytes: ${url}`);
    chunks.push(Buffer.from(chunk));
  }
  return Buffer.concat(chunks);
};

const sha256 = (data: Buffer) => createHash("sha256").update(data).digest("hex");

export function fileSha256(path: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const hash = createHash("sha256");
    createReadStream(path)
      .on("data", (chunk) => hash.update(chunk))
      .on("error", reject)
      .on("end", () => resolve(hash.digest("hex")));
  });
}

function json(data: Buffer, what: string): Record<string, unknown> {
  try {
    const value: unknown = JSON.parse(data.toString("utf8"));
    if (value && typeof value === "object" && !Array.isArray(value)) return value as Record<string, unknown>;
  } catch {
    // Refused below.
  }
  throw new CourierRefused(`${what} is not a JSON object`);
}

const at = (value: unknown, ...path: string[]): unknown =>
  path.reduce<unknown>(
    (node, key) => (node && typeof node === "object" ? (node as Record<string, unknown>)[key] : undefined),
    value,
  );

/**
 * A cached file, reused only when it still hashes to `digest`; otherwise fetched, checked and
 * written in place by rename, so a partial download is never mistaken for a cached one.
 */
async function cached(
  dir: string,
  name: string,
  digest: string,
  download: () => Promise<Buffer>,
): Promise<CourierFile> {
  if (!SHA256.test(digest)) throw new CourierRefused(`No digest to check ${name} against`);
  mkdirSync(dir, { recursive: true });
  const path = join(dir, name);
  if (existsSync(path) && (await fileSha256(path)) === digest)
    return { name, path, sha256: digest, size: statSync(path).size };
  const data = await download();
  if (sha256(data) !== digest) throw new CourierRefused(`Downloaded ${name} is not the recorded file`);
  const partial = `${path}.${process.pid}.partial`;
  rmSync(partial, { force: true });
  writeFileSync(partial, data, { mode: 0o600 });
  renameSync(partial, path);
  return { name, path, sha256: digest, size: data.length };
}

/**
 * The three bundle files of release vVERSION, by its API record: the same checks as the host's
 * `fetch_bundle` (a published release of exactly that version, one complete bundle record, every
 * asset matching its recorded digest).
 */
async function bundleFiles(version: string, os: ServerOs, cacheDir: string, get: CourierFetch): Promise<CourierFile[]> {
  const names = bundleFileNames(version, os);
  const record = json(
    await get(
      `https://api.github.com/repos/${BUNDLE_REPOSITORY}/releases/tags/v${version}`,
      LIMITS.json,
      "application/vnd.github+json",
    ),
    "The release record",
  );
  if (record.draft === true || record.prerelease !== version.includes("-") || record.tag_name !== `v${version}`)
    throw new CourierRefused("Target is not a published release of that version");
  const body = typeof record.body === "string" ? record.body : "";
  const records = [...body.matchAll(recordPattern(os))];
  if (records.length !== 1 || body.split(RECORD_TOKEN[os]).length !== 2)
    throw new CourierRefused(
      `Release v${version} has no complete ${os === "windows" ? "Windows " : ""}server bundle yet; retry later`,
    );
  const recorded = records[0]!.slice(1, 4);
  const assets = new Map(
    (Array.isArray(record.assets) ? record.assets : [])
      .map((asset) => asset as Record<string, unknown>)
      .map((asset) => [asset.name, asset] as const),
  );
  const dir = join(cacheDir, "bundles", `v${version}`);
  const files: CourierFile[] = [];
  for (const [index, name] of names.entries()) {
    const asset = assets.get(name);
    const url = asset?.browser_download_url;
    if (typeof url !== "string" || asset?.digest !== `sha256:${recorded[index]}`)
      throw new CourierRefused(`Release v${version}'s ${name} is missing or not the recorded one; retry later`);
    files.push(await cached(dir, name, recorded[index]!, () => get(url, index === 0 ? LIMITS.archive : LIMITS.small)));
  }
  return files;
}

/** The pinned cosign for the host's system and machine type (`uname -m`). */
async function cosignFile(os: ServerOs, machine: string, cacheDir: string, get: CourierFetch): Promise<CourierFile> {
  const pin = os === "windows" ? WINDOWS_COSIGN_PIN : COSIGN_PINS[machine];
  if (!pin) throw new CourierRefused(`No pinned cosign for ${machine}`);
  return cached(join(cacheDir, `cosign-${COSIGN_VERSION}`), pin.name, pin.sha256, () =>
    get(`https://github.com/sigstore/cosign/releases/download/${COSIGN_VERSION}/${pin.name}`, LIMITS.cosign),
  );
}

/**
 * Sigstore's current trusted root, found the way a TUF client finds it (timestamp, then the
 * snapshot it names, then the targets that snapshot names, then the target by its digest), and
 * checked against the length and digest the targets list. Always fetched fresh: it rotates.
 */
async function trustedRootFile(cacheDir: string, get: CourierFetch): Promise<CourierFile> {
  const version = (value: unknown, what: string): number => {
    if (typeof value !== "number" || !Number.isInteger(value) || value < 1)
      throw new CourierRefused(`Sigstore's ${what} has no version`);
    return value;
  };
  const timestamp = json(await get(`${SIGSTORE_TUF}/timestamp.json`, LIMITS.json), "Sigstore's timestamp");
  const snapshotVersion = version(at(timestamp, "signed", "meta", "snapshot.json", "version"), "timestamp");
  const snapshot = json(
    await get(`${SIGSTORE_TUF}/${snapshotVersion}.snapshot.json`, LIMITS.json),
    "Sigstore's snapshot",
  );
  const targetsVersion = version(at(snapshot, "signed", "meta", "targets.json", "version"), "snapshot");
  const targets = json(await get(`${SIGSTORE_TUF}/${targetsVersion}.targets.json`, LIMITS.json), "Sigstore's targets");
  const target = at(targets, "signed", "targets", TRUSTED_ROOT_FILE);
  const digest = at(target, "hashes", "sha256");
  const length = at(target, "length");
  if (typeof digest !== "string" || !SHA256.test(digest) || typeof length !== "number" || length > LIMITS.trustedRoot)
    throw new CourierRefused("Sigstore's targets do not describe a trusted root");
  // The host would refuse any other: say so here, before anything is carried.
  if (!TRUSTED_ROOT_PINS.includes(digest))
    throw new CourierRefused(
      "Sigstore lists a trusted root this version of Orrery does not pin yet, so the bundle cannot be carried. Update Orrery, or set the machine up so that it downloads the bundle itself (it needs internet access).",
    );
  const file = await cached(join(cacheDir, "sigstore"), TRUSTED_ROOT_FILE, digest, async () => {
    const data = await get(`${SIGSTORE_TUF}/targets/${digest}.${TRUSTED_ROOT_FILE}`, LIMITS.trustedRoot);
    if (data.length !== length) throw new CourierRefused("Sigstore's trusted root is not the listed length");
    return data;
  });
  const media = at(json(readFileSync(file.path), "Sigstore's trusted root"), "mediaType");
  if (typeof media !== "string" || !media.startsWith("application/vnd.dev.sigstore.trustedroot"))
    throw new CourierRefused("Sigstore's trusted root is not a trusted root");
  return file;
}

export interface PrepareCourierOptions {
  version: string;
  /** The host's system, as `serverOs` found it. Default: Linux. */
  os?: ServerOs;
  /** The host's `uname -m`. The carried server bundles are x64 only, so `x86_64`. */
  machine?: string;
  /** Where the files are cached on this computer, e.g. the app's data folder. */
  cacheDir: string;
  fetch?: CourierFetch;
}

/** Everything a host with no internet access needs to be set up or updated to `version`. */
export async function prepareCourier(options: PrepareCourierOptions): Promise<CourierPackage> {
  if (!VERSION.test(options.version)) throw new CourierRefused(`Not a release version: ${options.version}`);
  const machine = options.machine ?? "x86_64";
  if (machine !== "x86_64") throw new CourierRefused("The server bundle is linux-x64 or win-x64 only");
  const os = options.os ?? "linux";
  const get = options.fetch ?? httpsFetch;
  const bundle = await bundleFiles(options.version, os, options.cacheDir, get);
  const cosign = await cosignFile(os, machine, options.cacheDir, get);
  const root = await trustedRootFile(options.cacheDir, get);
  return { version: options.version, files: [...bundle, cosign, root] };
}

/**
 * The parent of every directory the courier makes on a host, relative to the account's home
 * (ssh runs remote commands there). Each push makes a new child with a name only this computer
 * chose, so the courier only ever writes into, and removes, a directory it created.
 */
export const COURIER_PARENT = ".cache/orrery-courier";
/** An absolute path on the host, as `realpath` prints one, in characters that are one remote word. */
const ABSOLUTE = /^\/[A-Za-z0-9._/-]{1,400}$/;
/** The same parent on a Windows server, relative to the account's `%LOCALAPPDATA%`. */
export const WINDOWS_COURIER_PARENT = "orrery-courier";
/** An absolute path on a Windows server: a local drive, and nothing PowerShell would expand. */
const WINDOWS_ABSOLUTE = /^[A-Za-z]:\\[A-Za-z0-9._ \\-]{1,400}$/;
/** What a pushed file may be called there: one path segment, safe inside a PowerShell literal. */
const WINDOWS_FILE = /^[A-Za-z0-9_][A-Za-z0-9._-]{0,199}$/;
/** The prefix of each line a courier program on Windows answers with. */
const WINDOWS_LINE = "orrery-courier: ";

/** A directory a push made on the host: its path from the home, and the same path resolved. */
export interface CourierScratch {
  /**
   * `.cache/orrery-courier/<random>` (from the home), or on Windows `orrery-courier\\<random>`
   * (from `%LOCALAPPDATA%`): chosen here, never read back from the host.
   */
  relative: string;
  /** Its absolute path, for the setup's `--bundle` or `-Bundle`, checked to end with `relative`. */
  path: string;
}

/** What `push` needs from an open, pinned tunnel (`SshTunnel.exec` and `SshTunnel.upload`). */
export interface CourierTransport {
  /** `input` is the command's standard input: how a file reaches a Windows server. */
  exec(
    command: readonly string[],
    timeoutMs?: number,
    input?: string | Readable,
  ): Promise<{ code: number; stdout: string }>;
  /** Used for a Linux server only. `remotePath` is absolute. */
  upload(path: string, remotePath: string, timeoutMs?: number): Promise<void>;
}

/** A large archive over a slow tailnet path: minutes, not seconds. */
export const PUSH_TIMEOUT_MS = 30 * 60_000;

/**
 * Send the package into a new directory on the host and check every file arrived intact there.
 * The directory is `COURIER_PARENT/<random>`, made with plain `mkdir` (which fails if it exists),
 * so this push owns it. The checksum must run successfully and list every file at its digest.
 * The host's own signature check comes after, in the setup.
 */
export async function pushCourier(
  transport: CourierTransport,
  pkg: CourierPackage,
  os: ServerOs = "linux",
): Promise<CourierScratch> {
  if (os === "windows") return pushToWindows(transport, pkg.files);
  const relative = `${COURIER_PARENT}/${randomBytes(16).toString("hex")}`;
  if ((await transport.exec(["mkdir", "-p", "-m", "700", "--", COURIER_PARENT])).code !== 0)
    throw new CourierRefused("Could not make a scratch directory on the server");
  if ((await transport.exec(["mkdir", "-m", "700", "--", relative])).code !== 0)
    throw new CourierRefused("Could not make a scratch directory on the server");
  const scratch = { relative, path: "" };
  try {
    const resolved = await transport.exec(["realpath", "-e", "--", relative]);
    const path = resolved.stdout.endsWith("\n") ? resolved.stdout.slice(0, -1) : resolved.stdout;
    if (resolved.code !== 0 || !ABSOLUTE.test(path) || path.split("/").includes("..") || !path.endsWith(`/${relative}`))
      throw new CourierRefused("The server's scratch directory is not where it was made");
    scratch.path = path;
    for (const file of pkg.files) await transport.upload(file.path, `${path}/${file.name}`, PUSH_TIMEOUT_MS);
    const sums = await transport.exec(["sha256sum", "--", ...pkg.files.map((file) => `${relative}/${file.name}`)]);
    if (sums.code !== 0) throw new CourierRefused("The server could not check what arrived");
    const found = new Map(
      sums.stdout
        .split("\n")
        .map((line) => /^([0-9a-f]{64}) [ *](.+)$/.exec(line))
        .filter((match) => match !== null)
        .map((match) => [match[2]!, match[1]!] as const),
    );
    for (const file of pkg.files)
      if (found.get(`${relative}/${file.name}`) !== file.sha256)
        throw new CourierRefused(`${file.name} did not arrive intact on the server`);
    return scratch;
  } catch (error) {
    await dropCourier(transport, scratch);
    throw error;
  }
}

/** Remove a directory `pushCourier` made, by the path this computer chose. Best effort. */
export async function dropCourier(transport: CourierTransport, scratch: CourierScratch): Promise<void> {
  const windows = /^orrery-courier\\([0-9a-f]{32})$/.exec(scratch.relative);
  if (windows) {
    try {
      await runWindowsProgram(transport, windowsStep(windows[1]!, WINDOWS_DROP), {
        timeoutMs: WINDOWS_STEP_TIMEOUT_MS,
      });
    } catch {
      // Left on the host; a later push makes another.
    }
    return;
  }
  if (!/^\.cache\/orrery-courier\/[0-9a-f]{32}$/.test(scratch.relative)) return;
  try {
    await transport.exec(["rm", "-r", "-f", "--", scratch.relative]);
  } catch {
    // Left on the host; a later push makes another.
  }
}

/** Starting Windows PowerShell, and hashing or removing a large archive, on a slow machine. */
const WINDOWS_STEP_TIMEOUT_MS = 5 * 60_000;

/**
 * One courier step on Windows. `$parent` and `$dir` are the courier's directories; `Test-Plain` is
 * whether a path is a directory that is not a link or junction.
 */
const windowsStep = (id: string, body: string) => `$parent=Join-Path $env:LOCALAPPDATA '${WINDOWS_COURIER_PARENT}'
$dir=Join-Path $parent '${id}'
function Test-Plain($p){[IO.Directory]::Exists($p) -and (([IO.File]::GetAttributes($p) -band [IO.FileAttributes]::ReparsePoint) -eq 0)}
${body}`;

/**
 * Make the directory, for the account, SYSTEM and Administrators only, whatever was there before:
 * - the parent may be from an earlier push or anyone's making. One owned by any other account is
 *   refused (its owner could always open it up again); otherwise its access list is replaced, so
 *   no one else can swap a directory inside it, and read back.
 * - the push's own directory is made with that access list from the start, never opened first and
 *   closed later, and is read back too: new, empty and private before a byte is sent.
 * Files made in it inherit the list, the account's own entry included, so a daemon without the
 * administrator rights of the session that carried them can still read them.
 */
const WINDOWS_MAKE = `$sid=[Security.Principal.SecurityIdentifier]
$trusted=@([Security.Principal.WindowsIdentity]::GetCurrent().User.Value,'S-1-5-18','S-1-5-32-544')
$private=New-Object Security.AccessControl.DirectorySecurity
$private.SetAccessRuleProtection($true,$false)
foreach($id in $trusted){$private.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule((New-Object Security.Principal.SecurityIdentifier($id)),'FullControl','ContainerInherit,ObjectInherit','None','Allow')))}
function Assert-Owned($p){
if(-not(Test-Plain $p)){throw 'not a plain directory'}
if($trusted -notcontains [IO.Directory]::GetAccessControl($p).GetOwner($sid).Value){throw 'owned by another account'}
}
function Assert-Private($p){
Assert-Owned $p
$acl=[IO.Directory]::GetAccessControl($p)
if(-not $acl.AreAccessRulesProtected){throw 'inherits access'}
foreach($rule in $acl.GetAccessRules($true,$true,$sid)){
if($rule.AccessControlType -eq 'Allow' -and $trusted -notcontains $rule.IdentityReference.Value){throw 'open to another account'}
}
}
if(-not [IO.Directory]::Exists($parent)){$null=[IO.Directory]::CreateDirectory($parent,$private)}
Assert-Owned $parent
[IO.Directory]::SetAccessControl($parent,$private)
Assert-Private $parent
if([IO.Directory]::Exists($dir) -or [IO.File]::Exists($dir)){throw 'already there'}
$null=[IO.Directory]::CreateDirectory($dir,$private)
Assert-Private $dir
if([IO.Directory]::GetFileSystemEntries($dir).Length -ne 0){throw 'not empty'}
[Console]::Out.WriteLine('${WINDOWS_LINE}'+$dir)`;

/**
 * Write exactly `size` bytes of `$stdin`, as they come, to a new file. It never waits for the end of
 * the input; `runWindowsProgram` cuts the session when it has fewer to send.
 */
const windowsReceive = (
  name: string,
  size: number,
) => `if(-not((Test-Plain $parent) -and (Test-Plain $dir))){throw 'not a plain directory'}
$out=New-Object IO.FileStream((Join-Path $dir '${name}'),[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::None)
try{
$left=[long]${size}
$b=New-Object byte[] 1048576
while($left -gt 0){
$n=$stdin.Read($b,0,[int][Math]::Min($b.Length,$left))
if($n -le 0){throw 'the file was cut short'}
$out.Write($b,0,$n)
$left-=$n
}
}finally{$out.Dispose()}`;

/** The digest of one file as it is on the server's disk. */
const windowsSum = (name: string) =>
  `[Console]::Out.WriteLine('${WINDOWS_LINE}'+(Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $dir '${name}')).Hash.ToLowerInvariant())`;

/** Remove the directory; tried again while a virus scanner still holds a file in it. */
const WINDOWS_DROP = `if((Test-Plain $parent) -and (Test-Plain $dir)){
for($i=0;$i -lt 10 -and [IO.Directory]::Exists($dir);$i++){
try{[IO.Directory]::Delete($dir,$true)}catch{Start-Sleep -Milliseconds 500}
}
}`;

/** The one line a courier program answered with, or `undefined`. */
function windowsAnswer(result: { code: number; stdout: string }): string | undefined {
  const lines = result.stdout.split(/\r?\n/).filter((line) => line.startsWith(WINDOWS_LINE));
  return result.code === 0 && lines.length === 1 ? lines[0]!.slice(WINDOWS_LINE.length) : undefined;
}

/** `pushCourier` to a Windows server: the same directory ownership and digest checks. */
async function pushToWindows(transport: CourierTransport, files: readonly CourierFile[]): Promise<CourierScratch> {
  for (const file of files)
    if (!WINDOWS_FILE.test(file.name) || !Number.isSafeInteger(file.size) || file.size < 0)
      throw new CourierRefused(`${file.name} cannot be carried to a Windows server`);
  const id = randomBytes(16).toString("hex");
  const scratch = { relative: `${WINDOWS_COURIER_PARENT}\\${id}`, path: "" };
  const step = (body: string) =>
    runWindowsProgram(transport, windowsStep(id, body), { timeoutMs: WINDOWS_STEP_TIMEOUT_MS });
  const made = await step(WINDOWS_MAKE);
  if (made.code !== 0) throw new CourierRefused("Could not make a scratch directory on the server");
  try {
    const path = windowsAnswer(made);
    if (
      path === undefined ||
      !WINDOWS_ABSOLUTE.test(path) ||
      path.split("\\").includes("..") ||
      !path.endsWith(`\\${scratch.relative}`)
    )
      throw new CourierRefused("The server's scratch directory is not where it was made");
    scratch.path = path;
    for (const file of files) {
      const sent = await runWindowsProgram(transport, windowsStep(id, windowsReceive(file.name, file.size)), {
        timeoutMs: PUSH_TIMEOUT_MS,
        file: { path: file.path, size: file.size },
      });
      if (sent.code !== 0) throw new CourierRefused(`${file.name} could not be copied to the server`);
      const sum = await step(windowsSum(file.name));
      if (sum.code !== 0) throw new CourierRefused("The server could not check what arrived");
      if (windowsAnswer(sum) !== file.sha256)
        throw new CourierRefused(`${file.name} did not arrive intact on the server`);
    }
    return scratch;
  } catch (error) {
    await dropCourier(transport, scratch);
    throw error;
  }
}
