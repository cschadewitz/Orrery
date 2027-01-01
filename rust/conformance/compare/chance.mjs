/** Requests made up at random, the same ones for both daemons. */
import { connect } from "node:net";
import { headersOf, readable } from "./daemon.mjs";

const ANSWER_MS = 20_000;
/** An answer that stays open, as a stream of events does, is over when it has said nothing for so long. */
const QUIET_MS = 250;

/**
 * Choices that follow from `seed` alone, so both daemons get the same. `ORRERY_COMPARE_SEED` makes up other
 * requests than the ones that are always played.
 */
export function chance(seed = Number(process.env.ORRERY_COMPARE_SEED ?? 1)) {
  let state = (seed * 0x9e3779b9) >>> 0;
  /** From 0 up to 1 (mulberry32). */
  const next = () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = Math.imul(state ^ (state >>> 15), state | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
  };
  const below = (count) => Math.floor(next() * count);
  const one = (list) => list[below(list.length)];
  return {
    below,
    one,
    maybe: (share) => next() < share,
    /** The first of `list` mostly, and one of the others in `share` of the cases. */
    mostly: (share, [usual, ...others]) => (next() < share ? one(others) : usual),
  };
}

/**
 * Send `bytes` over a connection of its own, as they are, and answer with what comes back until the daemon
 * closes it: the status, the headers and the body, or how it hung up.
 */
export const exchangeRaw = (url, bytes) =>
  new Promise((resolve) => {
    const chunks = [];
    let quiet;
    const socket = connect({ host: url.hostname, port: url.port }, () => socket.write(bytes));
    const over = (how) => {
      clearTimeout(quiet);
      clearTimeout(late);
      socket.destroy();
      resolve(answerOf(Buffer.concat(chunks), how));
    };
    const late = setTimeout(() => over("late"), ANSWER_MS);
    socket.on("data", (chunk) => {
      chunks.push(chunk);
      clearTimeout(quiet);
      quiet = setTimeout(() => over("open"), chunks.length > 0 && isStream(chunks) ? QUIET_MS : ANSWER_MS);
    });
    socket.once("end", () => over("closed"));
    // A request that is refused before its body was read ends with a reset instead, if some of the body still lay
    // unread as the daemon closed: a matter of speed on either side, and the same to whoever has the whole answer.
    socket.once("error", ({ code }) => over(code === "ECONNRESET" && isWhole(chunks) ? "closed" : code));
  });

/** Whether an answer is here up to its end, as its own headers tell it. */
function isWhole(chunks) {
  const text = Buffer.concat(chunks).toString("latin1");
  const end = text.indexOf("\r\n\r\n");
  if (end < 0) return false;
  const [head, body] = [text.slice(0, end), text.slice(end + 4)];
  if (/^transfer-encoding: *chunked$/im.test(head)) return /(^|\r\n)0\r\n\r\n$/.test(body);
  const length = /^content-length: *(\d+)$/im.exec(head)?.[1];
  return length !== undefined && body.length === Number(length);
}

const isStream = (chunks) => /^content-type: text\/event-stream/im.test(Buffer.concat(chunks).toString("latin1"));

function answerOf(bytes, how) {
  const end = bytes.indexOf("\r\n\r\n");
  if (end < 0) return { how, text: bytes.toString("latin1") };
  const [first, ...lines] = bytes.subarray(0, end).toString("latin1").split("\r\n");
  const raw = lines.flatMap((line) => [line.slice(0, line.indexOf(":")), line.slice(line.indexOf(":") + 1).trim()]);
  const rest = bytes.subarray(end + 4);
  const body = /^transfer-encoding: *chunked$/im.test(lines.join("\n")) ? unchunked(rest) : rest;
  return { how, first, headers: headersOf(raw), body: readable(body.toString("utf8")) };
}

function unchunked(bytes) {
  const parts = [];
  for (let at = 0; at < bytes.length;) {
    const line = bytes.indexOf("\r\n", at);
    const length = Number.parseInt(bytes.subarray(at, line).toString("latin1"), 16);
    if (line < 0 || !(length > 0)) break;
    parts.push(bytes.subarray(line + 2, line + 2 + length));
    at = line + 2 + length + 2;
  }
  return Buffer.concat(parts);
}
