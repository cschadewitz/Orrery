/**
 * The certificate the daemon makes for its local network listener (#2015) when the owner names
 * none: P-256, self-signed, the bound address and the configured names as subject alternative
 * names, kept in the auth directory (key mode 0600) and reused across restarts, so the
 * fingerprint a person compared once stays the same.
 *
 * Node can make the key and sign, but has no certificate builder, so the certificate's DER is
 * written here: a fixed, minimal X.509 v3 shape (no library, nothing parsed from outside). Node's
 * own `X509Certificate` reads the result back before it is used.
 *
 * A certificate on file is reused while it parses, matches its key, names exactly the addresses
 * and names asked for, and has more than 30 days left. Otherwise a new one is made, and the
 * fingerprint changes; `orrery serve` and `orrery dashboard status` print it either way.
 *
 * The key's privacy is established, not assumed (`LanKeyStorage`):
 *
 * - **POSIX.** The auth directory must be a real directory owned by this user with no group or
 *   other bits, or nothing is written and the start is refused. A new key is created through
 *   `O_CREAT | O_EXCL | O_NOFOLLOW` at mode 0600 (never wider, whatever the umask), checked by
 *   its open handle, flushed and renamed into place. A key on file is opened `O_NOFOLLOW` and
 *   trusted only when that handle is a regular file with one link, owned by this user, with no
 *   group or other bits; anything else refuses the start and names the file, because a key
 *   others could read is no longer the owner's alone. The certificate beside it must be a
 *   regular file of this user's that no one else can write.
 * - **Windows (#2330).** Mode bits are not an ACL, so Node's file steps are not used. The key
 *   is kept through the packaged first-run native layer (`@orrery/protocol/first-run-fence`),
 *   as the judge's budget is: in its own directory, `auth\dashboard-lan`, created by that layer
 *   with a protected DACL naming only this user and SYSTEM (never adopted from an existing one),
 *   checked with its whole ancestry and ownership on every start, and written through a
 *   flushed temporary file renamed by handle. Where that layer is not present or refuses the
 *   directory (a workspace under a folder others can write, say), nothing is written: the start
 *   makes a certificate in memory only, as before, and its fingerprint changes on every
 *   restart. An owner who wants one that lasts there names their own with
 *   `--dashboard-tls-cert`/`--dashboard-tls-key`.
 */
import { X509Certificate, createPrivateKey, generateKeyPairSync, randomBytes, sign } from "node:crypto";
import {
  closeSync,
  constants,
  fstatSync,
  fsyncSync,
  lstatSync,
  openSync,
  readFileSync,
  renameSync,
  rmSync,
  writeSync,
  type Stats,
} from "node:fs";
import { isIP } from "node:net";
import {
  windowsAvailable,
  windowsDirectory,
  windowsPrivateChild,
  windowsRead,
  windowsWrite,
} from "@orrery/protocol/first-run-fence";
import { join } from "node:path";
import { DaemonSecurityError } from "../auth/transport.js";
import { addressBytes, plainAddress } from "./lan.js";

/** The files in the auth directory (on Windows, in its `dashboard-lan` directory). */
export const LAN_KEY_FILE = "dashboard-lan.key.pem";
export const LAN_CERT_FILE = "dashboard-lan.cert.pem";
/** The Windows key's own directory under the auth directory, private by the native layer. */
export const LAN_WINDOWS_DIRECTORY = "dashboard-lan";
/** The most a key or certificate file is read: either is well under 4 KiB. */
const PEM_LIMIT = 16_384;

const DAY_MS = 24 * 60 * 60 * 1000;
/** How long a made certificate lasts, and how close to its end it is replaced. */
const LIFETIME_DAYS = 397;
const RENEW_DAYS = 30;

// --- DER, only the few shapes a certificate needs -------------------------------------------

function length(n: number): Buffer {
  if (n < 0x80) return Buffer.from([n]);
  const bytes: number[] = [];
  for (let v = n; v > 0; v >>= 8) bytes.unshift(v & 0xff);
  return Buffer.from([0x80 | bytes.length, ...bytes]);
}
function tlv(tag: number, body: Buffer): Buffer {
  return Buffer.concat([Buffer.from([tag]), length(body.length), body]);
}
const seq = (...items: Buffer[]) => tlv(0x30, Buffer.concat(items));
const set = (...items: Buffer[]) => tlv(0x31, Buffer.concat(items));
const octets = (body: Buffer) => tlv(0x04, body);
const bits = (body: Buffer) => tlv(0x03, Buffer.concat([Buffer.from([0]), body]));
const explicit = (n: number, body: Buffer) => tlv(0xa0 | n, body);
function oid(text: string): Buffer {
  const [a, b, ...rest] = text.split(".").map(Number) as [number, number, ...number[]];
  const out = [a * 40 + b];
  for (const part of rest) {
    const chunk: number[] = [part & 0x7f];
    for (let v = part >> 7; v > 0; v >>= 7) chunk.unshift((v & 0x7f) | 0x80);
    out.push(...chunk);
  }
  return tlv(0x06, Buffer.from(out));
}
function integer(bytes: Buffer): Buffer {
  return tlv(0x02, bytes[0]! & 0x80 ? Buffer.concat([Buffer.from([0]), bytes]) : bytes);
}
function time(date: Date): Buffer {
  const iso = date.toISOString();
  const compact = `${iso.slice(2, 4)}${iso.slice(5, 7)}${iso.slice(8, 10)}${iso.slice(11, 13)}${iso.slice(14, 16)}${iso.slice(17, 19)}Z`;
  // UTCTime until 2049, GeneralizedTime from 2050 on (RFC 5280, 4.1.2.5).
  return date.getUTCFullYear() < 2050
    ? tlv(0x17, Buffer.from(compact, "ascii"))
    : tlv(0x18, Buffer.from(`${iso.slice(0, 2)}${compact}`, "ascii"));
}
const name = (common: string) => seq(set(seq(oid("2.5.4.3"), tlv(0x0c, Buffer.from(common, "utf8")))));
const extension = (id: string, critical: boolean, value: Buffer) =>
  seq(oid(id), ...(critical ? [tlv(0x01, Buffer.from([0xff]))] : []), octets(value));

/** What a made certificate names: IP addresses (no zone) and DNS names. */
export interface LanCertificateSubject {
  addresses: readonly string[];
  names: readonly string[];
}

/** A new P-256 key and a self-signed certificate for `subject`, both PEM. */
export function makeLanCertificate(subject: LanCertificateSubject, now = new Date()): { cert: string; key: string } {
  const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });
  const ecdsaSha256 = seq(oid("1.2.840.10045.4.3.2"));
  const sans = seq(
    ...subject.names.map((n) => tlv(0x82, Buffer.from(n, "ascii"))),
    ...subject.addresses.map((a) => tlv(0x87, Buffer.from(addressBytes(plainAddress(a))))),
  );
  const serial = randomBytes(16);
  serial[0] = serial[0]! & 0x7f || 0x01;
  const issuer = name("Orrery dashboard (local network)");
  const tbs = seq(
    explicit(0, integer(Buffer.from([2]))),
    integer(serial),
    ecdsaSha256,
    issuer,
    seq(time(new Date(now.getTime() - DAY_MS)), time(new Date(now.getTime() + LIFETIME_DAYS * DAY_MS))),
    issuer,
    publicKey.export({ type: "spki", format: "der" }),
    explicit(
      3,
      seq(
        extension("2.5.29.17", false, sans),
        extension("2.5.29.19", true, seq()),
        // digitalSignature only.
        extension("2.5.29.15", true, tlv(0x03, Buffer.from([0x07, 0x80]))),
        // serverAuth only.
        extension("2.5.29.37", false, seq(oid("1.3.6.1.5.5.7.3.1"))),
      ),
    ),
  );
  const signature = sign("sha256", tbs, { key: privateKey, dsaEncoding: "der" });
  const der = seq(tbs, ecdsaSha256, bits(signature));
  const cert = `-----BEGIN CERTIFICATE-----\n${der
    .toString("base64")
    .replace(/(.{64})/g, "$1\n")
    .replace(/\n$/, "")}\n-----END CERTIFICATE-----\n`;
  return { cert, key: privateKey.export({ type: "pkcs8", format: "pem" }).toString() };
}

/** The subject alternative names `cert` carries, as `IP Address:…` and `DNS:…` entries, sorted. */
export function certificateNames(cert: X509Certificate): string[] {
  return (cert.subjectAltName ?? "")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean)
    .sort();
}

function wantedNames(subject: LanCertificateSubject): string[] {
  return [
    ...subject.addresses.map((a) => {
      const plain = plainAddress(a);
      // Node prints an IPv6 SAN in full and upper case, with no `::` shortening.
      if (isIP(plain) !== 6) return `IP Address:${plain}`;
      const b = addressBytes(plain);
      const groups: string[] = [];
      for (let i = 0; i < 16; i += 2) groups.push(((b[i]! << 8) | b[i + 1]!).toString(16).toUpperCase());
      return `IP Address:${groups.join(":")}`;
    }),
    ...subject.names.map((n) => `DNS:${n}`),
  ].sort();
}

/**
 * How the key's privacy is established on this machine. `NODE_LAN_KEY_STORAGE` outside tests;
 * tests replace the platform, the user and what a stat reports, to reach every refusal without a
 * second account or a Windows runner.
 */
export interface LanKeyStorage {
  readonly platform: NodeJS.Platform;
  /** This process's user id; `undefined` where there is none (Windows). */
  readonly uid: number | undefined;
  /** `fs.lstatSync`: a path's own entry, never a link's target. */
  readonly lstat: (path: string) => Stats;
  /** `fs.fstatSync`: what an open handle is. */
  readonly fstat: (fd: number) => Stats;
  /**
   * On Windows, the first-run native layer, or `undefined` where it is not present (a source
   * checkout without the built addon): the key is then kept in memory only.
   */
  readonly windows?: () => WindowsLanKeyBoundary | undefined;
}

/**
 * The first-run native Windows layer as the key uses it (`@orrery/protocol/first-run-fence`).
 * Each call throws on anything it cannot verify.
 */
export interface WindowsLanKeyBoundary {
  /** Verifies a directory: plain, owned by this user, a protected owner-only DACL, safe ancestry. */
  readonly directory: (path: string) => void;
  /** Creates one directory under an existing parent with a protected owner-only DACL. Never adopts one. */
  readonly mkdirPrivate: (path: string) => void;
  /** Reads a regular, single-link file with a safe ACL in a verified private directory. */
  readonly read: (path: string, limit: number) => string;
  /** Replaces one of the two fixed files: owner-only temporary file, flushed, renamed by handle. */
  readonly replace: (path: string, text: string) => void;
}

/** The first-run layer's functions, as `@orrery/protocol/first-run-fence` exports them. */
export interface WindowsFirstRunFunctions {
  readonly available: () => boolean;
  readonly directory: (path: string) => unknown;
  readonly privateChild: (path: string) => unknown;
  readonly read: (path: string, limit: number) => string;
  readonly write: (path: string, text: string, replace: boolean) => void;
}

/**
 * The key's boundary over the first-run layer, or `undefined` when its addon does not load here.
 * Availability is settled first, by loading the addon, so that every later throw is a refusal by
 * the loaded verifier, never a missing addon.
 */
export function windowsLanKeyBoundary(fence: WindowsFirstRunFunctions): WindowsLanKeyBoundary | undefined {
  if (!fence.available()) return undefined;
  return Object.freeze({
    directory: (path: string) => {
      fence.directory(path);
    },
    mkdirPrivate: (path: string) => {
      fence.privateChild(path);
    },
    read: (path: string, limit: number) => fence.read(path, limit),
    replace: (path: string, text: string) => fence.write(path, text, true),
  });
}

/** The real native layer, loaded only on Windows when the key is asked for there. */
function nativeWindowsLanKeyBoundary(): WindowsLanKeyBoundary | undefined {
  if (process.platform !== "win32") return undefined;
  return windowsLanKeyBoundary({
    available: windowsAvailable,
    directory: windowsDirectory,
    privateChild: windowsPrivateChild,
    read: windowsRead,
    write: windowsWrite,
  });
}

export const NODE_LAN_KEY_STORAGE: LanKeyStorage = {
  platform: process.platform,
  uid: process.getuid?.(),
  lstat: (path) => lstatSync(path),
  fstat: (fd) => fstatSync(fd),
  windows: nativeWindowsLanKeyBoundary,
};

/** Whether `storage` can keep a key whose privacy it can check: POSIX owner and mode. */
function persists(storage: LanKeyStorage): storage is LanKeyStorage & { uid: number } {
  return storage.platform !== "win32" && storage.uid !== undefined;
}

/** Why `info` is not a file only its owner can read and write, or `undefined`. */
function privateFileRefusal(info: Stats, uid: number): string | undefined {
  if (!info.isFile()) return "it is not a regular file";
  if (info.nlink !== 1) return "it has more than one link";
  if (info.uid !== uid) return "another user owns it";
  if ((info.mode & 0o077) !== 0)
    return `its mode is ${(info.mode & 0o777).toString(8).padStart(4, "0")}, readable or writable by others`;
  return undefined;
}

/** The auth directory checked: a real directory, this user's, with no group or other bits. */
function checkDirectory(dir: string, storage: LanKeyStorage & { uid: number }): void {
  let info: Stats;
  try {
    info = storage.lstat(dir);
  } catch {
    throw new DaemonSecurityError(`the auth directory '${dir}' cannot be read to keep the dashboard's key there`);
  }
  const why = !info.isDirectory()
    ? "it is not a directory"
    : info.uid !== storage.uid
      ? "another user owns it"
      : (info.mode & 0o077) !== 0
        ? `its mode is ${(info.mode & 0o777).toString(8).padStart(4, "0")}, open to others`
        : undefined;
  if (why)
    throw new DaemonSecurityError(
      `the dashboard's local network key cannot be kept private in '${dir}': ${why}. Make it 0700 and yours, or name your own certificate with --dashboard-tls-cert and --dashboard-tls-key`,
    );
}

/** A file read through one handle that was checked first; `undefined` when it does not exist. */
function readChecked(
  path: string,
  storage: LanKeyStorage & { uid: number },
  check: (info: Stats) => string | undefined,
): string | undefined {
  let fd: number;
  try {
    fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw new DaemonSecurityError(
      `the dashboard's local network ${path.endsWith(LAN_KEY_FILE) ? "key" : "certificate"} '${path}' cannot be opened safely (${(error as NodeJS.ErrnoException).code ?? "error"}); remove it and a new one is made`,
    );
  }
  try {
    const why = check(storage.fstat(fd));
    if (why)
      throw new DaemonSecurityError(
        `the dashboard's local network ${path.endsWith(LAN_KEY_FILE) ? "key" : "certificate"} '${path}' is not private: ${why}. Remove it and a new one is made (its fingerprint changes), or name your own with --dashboard-tls-cert and --dashboard-tls-key`,
      );
    return readFileSync(fd, "utf8");
  } finally {
    closeSync(fd);
  }
}

/** The certificate on file, when it may be used again for `subject` at `now`. Throws when it is not private. */
function reusable(
  dir: string,
  subject: LanCertificateSubject,
  now: Date,
  storage: LanKeyStorage & { uid: number },
): { cert: string; key: string } | undefined {
  const key = readChecked(join(dir, LAN_KEY_FILE), storage, (info) => privateFileRefusal(info, storage.uid));
  const cert = readChecked(join(dir, LAN_CERT_FILE), storage, (info) =>
    !info.isFile()
      ? "it is not a regular file"
      : info.uid !== storage.uid
        ? "another user owns it"
        : (info.mode & 0o022) !== 0
          ? "others can write it"
          : undefined,
  );
  return fits(cert, key, subject, now);
}

/** The pair, when it parses, matches, still names `subject` and has more than 30 days left. */
function fits(
  cert: string | undefined,
  key: string | undefined,
  subject: LanCertificateSubject,
  now: Date,
): { cert: string; key: string } | undefined {
  if (key === undefined || cert === undefined) return undefined;
  try {
    const parsed = new X509Certificate(cert);
    if (!parsed.checkPrivateKey(createPrivateKey(key))) return undefined;
    if (new Date(parsed.validTo).getTime() - now.getTime() < RENEW_DAYS * DAY_MS) return undefined;
    if (JSON.stringify(certificateNames(parsed)) !== JSON.stringify(wantedNames(subject))) return undefined;
    return { cert, key };
  } catch {
    return undefined;
  }
}

/** Whether `path` has an entry of its own (a link counts; the native layer then refuses it). */
function present(path: string, storage: LanKeyStorage): boolean {
  try {
    storage.lstat(path);
    return true;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
    throw new DaemonSecurityError(
      `the dashboard's local network key '${path}' cannot be checked (${(error as NodeJS.ErrnoException).code ?? "error"})`,
    );
  }
}

/**
 * Windows (#2330): the pair kept in `auth\dashboard-lan` through the native layer, or
 * `undefined` when that layer's addon does not load here (whatever is on file is then left
 * untouched and unread) or it cannot make a new directory private, so the caller
 * keeps a pair in memory only. A directory or file already there that the layer refuses stops
 * the start: a key others could read or replace is no longer the owner's alone.
 */
function windowsPair(
  dir: string,
  subject: LanCertificateSubject,
  now: Date,
  storage: LanKeyStorage,
): { cert: string; key: string; made: boolean } | undefined {
  const boundary = storage.windows?.();
  if (!boundary) return undefined;
  const home = join(dir, LAN_WINDOWS_DIRECTORY);
  // Only the loaded verifier reaches here (`windowsLanKeyBoundary` settles the addon first), so a
  // throw is its finding about this path, named in the refusal.
  const refuse = (what: string, path: string, error: unknown): never => {
    throw new DaemonSecurityError(
      `the dashboard's local network ${what} '${path}' is not private to you (${error instanceof Error ? error.message : String(error)}). Remove it and a new one is made (its fingerprint changes), or name your own certificate with --dashboard-tls-cert and --dashboard-tls-key`,
    );
  };
  if (!present(home, storage)) {
    try {
      boundary.mkdirPrivate(home);
    } catch {
      // A parent the layer will not build on (one others can write, a network drive): no key is kept.
      return undefined;
    }
  }
  try {
    boundary.directory(home);
  } catch (error) {
    refuse("key directory", home, error);
  }
  const read = (file: string): string | undefined => {
    const path = join(home, file);
    if (!present(path, storage)) return undefined;
    try {
      return boundary.read(path, PEM_LIMIT);
    } catch (error) {
      return refuse(file === LAN_KEY_FILE ? "key" : "certificate", path, error);
    }
  };
  const kept = fits(read(LAN_CERT_FILE), read(LAN_KEY_FILE), subject, now);
  if (kept) return { ...kept, made: false };
  const pair = makeLanCertificate(subject, now);
  // Key first, so a crash leaves no certificate without its key.
  boundary.replace(join(home, LAN_KEY_FILE), pair.key);
  boundary.replace(join(home, LAN_CERT_FILE), pair.cert);
  return { ...pair, made: true };
}

/**
 * Write `text` to `file` through a new temporary file made owner-only at creation
 * (`O_EXCL | O_NOFOLLOW`, mode 0600), checked by its handle, flushed, then renamed into place.
 */
function writeOwnerOnly(file: string, text: string, storage: LanKeyStorage & { uid: number }): void {
  const temporary = `${file}.${process.pid}.${randomBytes(4).toString("hex")}.tmp`;
  const fd = openSync(
    temporary,
    constants.O_WRONLY | constants.O_CREAT | constants.O_EXCL | constants.O_NOFOLLOW,
    0o600,
  );
  let done = false;
  try {
    const why = privateFileRefusal(storage.fstat(fd), storage.uid);
    if (why) throw new DaemonSecurityError(`the dashboard's local network key could not be made private: ${why}`);
    writeSync(fd, text);
    fsyncSync(fd);
    done = true;
  } finally {
    closeSync(fd);
    if (!done) rmSync(temporary, { force: true });
  }
  renameSync(temporary, file);
}

/**
 * The certificate and key for the local network listener: in `dir` (the auth directory), the
 * ones on file when they are private and still fit `subject`, or a new pair written there
 * owner-only; on Windows, the same in `auth\dashboard-lan` through the native layer; where
 * privacy cannot be established there, a new pair in memory only (`kept: "memory"`). Throws a `DaemonSecurityError`, writing nothing, when the directory or a key on
 * file is not private.
 */
export function lanCertificate(
  dir: string,
  subject: LanCertificateSubject,
  now = new Date(),
  storage: LanKeyStorage = NODE_LAN_KEY_STORAGE,
): { cert: string; key: string; fingerprint: string; made: boolean; kept: "file" | "memory" } {
  if (storage.platform === "win32") {
    const pair = windowsPair(dir, subject, now, storage);
    if (pair)
      return { ...pair, fingerprint: new X509Certificate(pair.cert).fingerprint256, made: pair.made, kept: "file" };
  }
  if (!persists(storage)) {
    const pair = makeLanCertificate(subject, now);
    return { ...pair, fingerprint: new X509Certificate(pair.cert).fingerprint256, made: true, kept: "memory" };
  }
  checkDirectory(dir, storage);
  const kept = reusable(dir, subject, now, storage);
  const pair = kept ?? makeLanCertificate(subject, now);
  // Key first, so a crash leaves no certificate without its key.
  if (!kept)
    for (const [file, text] of [
      [LAN_KEY_FILE, pair.key],
      [LAN_CERT_FILE, pair.cert],
    ] as const)
      writeOwnerOnly(join(dir, file), text, storage);
  return { ...pair, fingerprint: new X509Certificate(pair.cert).fingerprint256, made: !kept, kept: "file" };
}
