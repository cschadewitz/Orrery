/**
 * A small SFTP v3 server over stdin/stdout against the local file system, so
 * `SshHost`'s SFTP path is tested without sshd (and on Windows).
 *
 * Environment knobs for failure tests:
 * - FAKE_SFTP_REFUSE=1      exit before answering INIT (no sftp subsystem)
 * - FAKE_SFTP_DROP_AFTER=n  exit after answering n requests (a dropped session)
 * - FAKE_SFTP_COUNT_FILE=p  append one line per started session to p
 * - FAKE_SFTP_HANG_AFTER=n  stop answering (but stay up) after n requests
 * - FAKE_SFTP_MALFORMED_AFTER=n  answer request n+1 with a truncated ATTRS reply
 * - FAKE_SFTP_STAT_SIZE=n   report every STAT and FSTAT size as n (a lying or stale size)
 * - FAKE_SFTP_WRITE_FAIL_AT=n  fail every WRITE at offset >= n with "No space left on device"
 * - FAKE_SFTP_EXIT_EARLY=msg exit 255 before answering INIT, printing msg (auth/network failure)
 * - FAKE_SFTP_VERSION=v     answer INIT with version v ("short" sends a truncated VERSION)
 * - FAKE_SFTP_SILENT_INIT=1 never answer INIT
 * - FAKE_SFTP_LOG=p         append "write <offset>", "close" and "write-after-close" lines to p
 * - FAKE_SFTP_SWAP=from>to  just before the first OPEN, put a link to `to` in the place of `from`
 *   (#2539); with FAKE_SFTP_SWAP_BACK=1 what was there is put back right after that OPEN
 *
 * Besides OPEN/CLOSE/READ/WRITE/FSTAT/STAT/MKDIR it answers LSTAT, FSETSTAT (size), READLINK and
 * REALPATH, the last as OpenSSH's sftp_realpath does: links followed, a missing last name allowed.
 */
import {
  appendFileSync,
  closeSync,
  fstatSync,
  ftruncateSync,
  lstatSync,
  mkdirSync,
  openSync,
  readlinkSync,
  readSync,
  realpathSync,
  renameSync,
  statSync,
  symlinkSync,
  unlinkSync,
  writeSync,
} from "node:fs";
import { basename, dirname, join } from "node:path";

const FXP = {
  INIT: 1,
  VERSION: 2,
  OPEN: 3,
  CLOSE: 4,
  READ: 5,
  WRITE: 6,
  LSTAT: 7,
  FSTAT: 8,
  FSETSTAT: 10,
  MKDIR: 14,
  REALPATH: 16,
  STAT: 17,
  READLINK: 19,
};
const NAME = 104;
const STATUS = 101,
  HANDLE = 102,
  DATA = 103,
  ATTRS = 105;
const FX_OK = 0,
  FX_EOF = 1,
  FX_NO_SUCH_FILE = 2,
  FX_PERMISSION_DENIED = 3,
  FX_FAILURE = 4;

if (process.env.FAKE_SFTP_COUNT_FILE) appendFileSync(process.env.FAKE_SFTP_COUNT_FILE, "session\n");
if (process.env.FAKE_SFTP_REFUSE) {
  process.stderr.write("subsystem request failed on channel 0\n");
  process.exit(1);
}
if (process.env.FAKE_SFTP_EXIT_EARLY) {
  process.stderr.write(`${process.env.FAKE_SFTP_EXIT_EARLY}\n`);
  process.exit(255);
}
let dropAfter = Number(process.env.FAKE_SFTP_DROP_AFTER ?? Infinity);
let hangAfter = Number(process.env.FAKE_SFTP_HANG_AFTER ?? Infinity);
let malformedAfter = Number(process.env.FAKE_SFTP_MALFORMED_AFTER ?? Infinity);
const statSize = process.env.FAKE_SFTP_STAT_SIZE === undefined ? undefined : Number(process.env.FAKE_SFTP_STAT_SIZE);
const writeFailAt = Number(process.env.FAKE_SFTP_WRITE_FAIL_AT ?? Infinity);
const log = (line: string) => {
  if (process.env.FAKE_SFTP_LOG) appendFileSync(process.env.FAKE_SFTP_LOG, `${line}\n`);
};
const closedHandles = new Set<string>();

const handles = new Map<string, number>();
let nextHandle = 1;

const u32 = (n: number) => {
  const b = Buffer.alloc(4);
  b.writeUInt32BE(n >>> 0);
  return b;
};
const str = (b: Buffer | string) => {
  const v = typeof b === "string" ? Buffer.from(b) : b;
  return Buffer.concat([u32(v.length), v]);
};
/**
 * FAKE_SFTP_WITHHOLD_REPLY_TO=<packet type>: the first request of that type is carried out, then
 * the session drops before its reply is sent (a reply lost after the effect).
 */
let withholdType =
  process.env.FAKE_SFTP_WITHHOLD_REPLY_TO === undefined ? -1 : Number(process.env.FAKE_SFTP_WITHHOLD_REPLY_TO);
let withholding = false;
const send = (...parts: Buffer[]) => {
  if (withholding) process.exit(1);
  const body = Buffer.concat(parts);
  process.stdout.write(Buffer.concat([u32(body.length), body]));
};
const status = (id: number, code: number, msg: string) =>
  send(Buffer.from([STATUS]), u32(id), u32(code), str(msg), str(""));
const attrs = (st: { size: number; mode: number; atimeMs?: number; mtimeMs?: number }) => {
  const size = Buffer.alloc(8);
  size.writeBigUInt64BE(BigInt(st.size));
  if (st.mtimeMs === undefined) return Buffer.concat([u32(0x1 | 0x4), size, u32(st.mode)]);
  // As OpenSSH: times in whole seconds.
  const times = [u32(Math.floor((st.atimeMs ?? st.mtimeMs) / 1000)), u32(Math.floor(st.mtimeMs / 1000))];
  return Buffer.concat([u32(0x1 | 0x4 | 0x8), size, u32(st.mode), ...times]);
};
let swap = process.env.FAKE_SFTP_SWAP?.split(">");
const errStatus = (id: number, e: NodeJS.ErrnoException) =>
  status(
    id,
    e.code === "ENOENT" || e.code === "ENOTDIR"
      ? FX_NO_SUCH_FILE
      : e.code === "EACCES"
        ? FX_PERMISSION_DENIED
        : FX_FAILURE,
    e.code === "ENOENT" ? "No such file" : (e.message ?? "Failure"),
  );

let buf = Buffer.alloc(0);
process.stdin.on("data", (d: Buffer) => {
  buf = Buffer.concat([buf, d]);
  while (buf.length >= 4) {
    const len = buf.readUInt32BE(0);
    if (buf.length < 4 + len) return;
    const p = buf.subarray(4, 4 + len);
    buf = buf.subarray(4 + len);
    handle(p);
  }
});
process.stdin.on("end", () => process.exit(0));

function handle(p: Buffer): void {
  let off = 0;
  const rd32 = () => ((off += 4), p.readUInt32BE(off - 4));
  const rd64 = () => ((off += 8), Number(p.readBigUInt64BE(off - 8)));
  const rdBytes = () => {
    const n = rd32();
    off += n;
    return p.subarray(off - n, off);
  };
  const type = p[off++]!;
  if (type === FXP.INIT) {
    if (process.env.FAKE_SFTP_SILENT_INIT) return;
    const v = process.env.FAKE_SFTP_VERSION;
    if (v === "short") send(Buffer.from([FXP.VERSION]), Buffer.from([0, 0]));
    else send(Buffer.from([FXP.VERSION]), u32(v === undefined ? 3 : Number(v)));
    return;
  }
  const id = rd32();
  if (type === withholdType) {
    withholdType = -1;
    withholding = true;
  }
  if (dropAfter-- <= 0) process.exit(1);
  if (hangAfter-- <= 0) return;
  if (malformedAfter-- <= 0) {
    // ATTRS that promises a size and then ends: undecodable.
    send(Buffer.from([ATTRS]), u32(id), u32(0x1));
    return;
  }
  try {
    switch (type) {
      case FXP.OPEN: {
        const path = rdBytes().toString();
        const pflags = rd32();
        const flags = pflags & 0x02 ? (pflags & 0x20 ? "wx" : pflags & 0x10 ? "w" : "r+") : "r";
        const [from, to] = swap ?? [];
        swap = undefined;
        if (from && to) {
          renameSync(from, `${from}.was`);
          symlinkSync(to, from);
        }
        const fd = openSync(path, flags === "r+" && pflags & 0x08 ? "a+" : flags);
        if (from && process.env.FAKE_SFTP_SWAP_BACK) {
          unlinkSync(from);
          renameSync(`${from}.was`, from);
        }
        const h = String(nextHandle++);
        handles.set(h, fd);
        send(Buffer.from([HANDLE]), u32(id), str(h));
        return;
      }
      case FXP.CLOSE: {
        const h = rdBytes().toString();
        const fd = handles.get(h);
        if (fd === undefined) return status(id, FX_FAILURE, "bad handle");
        handles.delete(h);
        closedHandles.add(h);
        log("close");
        closeSync(fd);
        return status(id, FX_OK, "");
      }
      case FXP.READ: {
        const fd = handles.get(rdBytes().toString())!;
        const at = rd64();
        const n = rd32();
        const out = Buffer.alloc(n);
        const got = readSync(fd, out, 0, n, at);
        if (got === 0) return status(id, FX_EOF, "EOF");
        send(Buffer.from([DATA]), u32(id), str(out.subarray(0, got)));
        return;
      }
      case FXP.WRITE: {
        const h = rdBytes().toString();
        const fd = handles.get(h);
        const at = rd64();
        const data = rdBytes();
        if (fd === undefined) {
          if (closedHandles.has(h)) log("write-after-close");
          return status(id, FX_FAILURE, "bad handle");
        }
        log(`write ${at}`);
        if (at >= writeFailAt) return status(id, FX_FAILURE, "No space left on device");
        writeSync(fd, data, 0, data.length, at);
        return status(id, FX_OK, "");
      }
      case FXP.FSTAT: {
        const st = fstatSync(handles.get(rdBytes().toString())!);
        send(Buffer.from([ATTRS]), u32(id), attrs(statSize === undefined ? st : { size: statSize, mode: st.mode }));
        return;
      }
      case FXP.STAT: {
        const st = statSync(rdBytes().toString());
        send(Buffer.from([ATTRS]), u32(id), attrs(statSize === undefined ? st : { size: statSize, mode: st.mode }));
        return;
      }
      case FXP.LSTAT: {
        const st = lstatSync(rdBytes().toString());
        send(Buffer.from([ATTRS]), u32(id), attrs(st));
        return;
      }
      case FXP.FSETSTAT: {
        const fd = handles.get(rdBytes().toString())!;
        const flags = rd32();
        if (flags & 0x1) ftruncateSync(fd, rd64());
        return status(id, FX_OK, "");
      }
      case FXP.REALPATH: {
        // OpenSSH's sftp_realpath: links followed; a missing last component is allowed.
        const path = rdBytes().toString();
        let resolved: string;
        try {
          resolved = realpathSync(path);
        } catch (e) {
          if ((e as NodeJS.ErrnoException).code !== "ENOENT") throw e;
          let present = true;
          try {
            lstatSync(path);
          } catch {
            present = false;
          }
          if (present) throw e;
          resolved = join(realpathSync(dirname(path)), basename(path));
        }
        resolved = resolved.replace(/\\/g, "/");
        send(Buffer.from([NAME]), u32(id), u32(1), str(resolved), str(resolved), u32(0));
        return;
      }
      case FXP.READLINK: {
        const target = readlinkSync(rdBytes().toString());
        send(Buffer.from([NAME]), u32(id), u32(1), str(target), str(target), u32(0));
        return;
      }
      case FXP.MKDIR: {
        mkdirSync(rdBytes().toString());
        return status(id, FX_OK, "");
      }
      default:
        return status(id, 8, "unsupported");
    }
  } catch (e) {
    errStatus(id, e as NodeJS.ErrnoException);
  }
}
