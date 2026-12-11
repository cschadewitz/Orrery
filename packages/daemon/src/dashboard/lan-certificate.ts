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
 */
import { X509Certificate, createPrivateKey, generateKeyPairSync, randomBytes, sign } from "node:crypto";
import { chmodSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { isIP } from "node:net";
import { join } from "node:path";
import { addressBytes, plainAddress } from "./lan.js";

/** The files in the auth directory. */
export const LAN_KEY_FILE = "dashboard-lan.key.pem";
export const LAN_CERT_FILE = "dashboard-lan.cert.pem";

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

/** The certificate on file, when it may be used again for `subject` at `now`. */
function reusable(dir: string, subject: LanCertificateSubject, now: Date): { cert: string; key: string } | undefined {
  try {
    const cert = readFileSync(join(dir, LAN_CERT_FILE), "utf8");
    const key = readFileSync(join(dir, LAN_KEY_FILE), "utf8");
    const parsed = new X509Certificate(cert);
    if (!parsed.checkPrivateKey(createPrivateKey(key))) return undefined;
    if (new Date(parsed.validTo).getTime() - now.getTime() < RENEW_DAYS * DAY_MS) return undefined;
    if (JSON.stringify(certificateNames(parsed)) !== JSON.stringify(wantedNames(subject))) return undefined;
    return { cert, key };
  } catch {
    return undefined;
  }
}

/**
 * The certificate and key for the local network listener in `dir` (the auth directory, 0700):
 * the ones on file when they still fit `subject`, or a new pair written there, the key 0600.
 */
export function lanCertificate(
  dir: string,
  subject: LanCertificateSubject,
  now = new Date(),
): { cert: string; key: string; fingerprint: string; made: boolean } {
  const kept = reusable(dir, subject, now);
  const pair = kept ?? makeLanCertificate(subject, now);
  if (!kept) {
    // Key first, each through a temporary file, so a crash leaves no certificate without its key.
    for (const [file, text] of [
      [LAN_KEY_FILE, pair.key],
      [LAN_CERT_FILE, pair.cert],
    ] as const) {
      const temporary = join(dir, `${file}.${process.pid}.tmp`);
      writeFileSync(temporary, text, { mode: 0o600 });
      chmodSync(temporary, 0o600);
      renameSync(temporary, join(dir, file));
    }
  }
  return { ...pair, fingerprint: new X509Certificate(pair.cert).fingerprint256, made: !kept };
}
