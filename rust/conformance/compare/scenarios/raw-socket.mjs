/** Bytes on a WebSocket connection: handshakes and frames that no library would send, and what comes back. */
import { dial, read } from "./raw-http.mjs";

export const about = "handshakes and frames written byte by byte";

const TEXT = 1;
const BINARY = 2;
const CLOSE = 8;
const PING = 9;
const PONG = 10;

/** A frame from a client. */
function frame(opcode, content = "", { last = true } = {}) {
  const data = Buffer.from(content);
  const mask = Buffer.from([1, 2, 3, 4]);
  const head = [(last ? 0x80 : 0) | opcode];
  if (data.length < 126) head.push(0x80 | data.length);
  else {
    const length = Buffer.alloc(8);
    length.writeBigUInt64BE(BigInt(data.length));
    head.push(0x80 | 127, ...length);
  }
  return Buffer.concat([Buffer.from(head), mask, data.map((byte, i) => byte ^ mask[i % 4])]);
}

const goodbye = (code, reason = "") => frame(CLOSE, Buffer.from([code >> 8, code & 255, ...Buffer.from(reason)]));

/** The whole frames from the daemon in `bytes`. */
function framesIn(bytes) {
  const frames = [];
  for (let at = 0; at + 2 <= bytes.length;) {
    let size = bytes[at + 1];
    let head = at + 2;
    if (size === 126 && bytes.length >= head + 2) {
      size = bytes.readUInt16BE(head);
      head += 2;
    } else if (size === 127 && bytes.length >= head + 8) {
      size = Number(bytes.readBigUInt64BE(head));
      head += 8;
    }
    if (bytes.length < head + size) break;
    const data = bytes.subarray(head, head + size);
    const said = (bytes[at] & 15) === CLOSE &&
      size >= 2 && { code: data.readUInt16BE(0), reason: `${data.subarray(2)}` };
    frames.push({ first: bytes[at], ...(said || { data: data.toString("utf8") }) });
    at = head + size;
  }
  return frames;
}

export async function run(daemon) {
  const { url, token } = daemon;
  const asked = {
    host: `127.0.0.1:${url.port}`,
    authorization: `Bearer ${token}`,
    connection: "Upgrade",
    upgrade: "websocket",
    "sec-websocket-key": "dGhlIHNhbXBsZSBub25jZQ==",
    "sec-websocket-version": "13",
  };
  /** The request for a socket with some headers changed: a list is one that comes several times. */
  const upgrade = (headers = {}, line = "GET /socket HTTP/1.1") => {
    const all = Object.entries({ ...asked, ...headers }).flatMap(([name, value]) =>
      [value].flat().map((one) => (one === undefined ? "" : `${name}: ${one}\r\n`)),
    );
    return `${line}\r\n${all.join("")}\r\n`;
  };

  const handshake = async (step, headers, line) => {
    const connection = dial(url);
    connection.write(Buffer.from(upgrade(headers, line), "latin1"));
    const answered = () => read(connection).answers.length > 0;
    await connection.until(answered);
    // Whoever is refused is hung up on.
    const taken = read(connection).answers[0]?.status.startsWith("101");
    if (!taken) await connection.until(() => false);
    connection.hangUp();
    const { answers, rest } = read(connection);
    daemon.record(`the handshake with ${step}`, { answers, rest: rest.toString("latin1"), silent: connection.silent });
  };

  await handshake("nothing changed");
  await handshake("POST", {}, "POST /socket HTTP/1.1");
  await handshake("HTTP/1.0", {}, "GET /socket HTTP/1.0");
  await handshake("a query", {}, "GET /socket?x=1 HTTP/1.1");
  await handshake("a token in the query", {}, "GET /socket?token=1 HTTP/1.1");
  await handshake("a slash behind the path", {}, "GET /socket/ HTTP/1.1");
  await handshake("another path", {}, "GET /rpc HTTP/1.1");
  for (const [name, ...values] of [
    ["host", undefined, "example.com"],
    ["authorization", undefined, "Bearer x"],
    ["origin", "https://example.com", "null", `http://127.0.0.1:${url.port}`],
    ["expect", "100-continue", "nothing"],
    ["content-length", "0", "5"],
    ["transfer-encoding", "chunked"],
    ["connection", "keep-alive, upgrade", "UPGRADE"],
    ["upgrade", "h2c", "WebSocket", "websocket, h2c"],
    ["sec-websocket-key", undefined, "abc", "dGhlIHNhbXBsZSBub25jZQ"],
    ["sec-websocket-version", undefined, "7", "8", "14", "013"],
    ["sec-websocket-extensions", "permessage-deflate; client_max_window_bits", ";;"],
    ["sec-websocket-protocol", "orrery.v1", "orca.v1", "chat", "orca.v1, orrery.v1", "chat, orrery.v1"],
    ["sec-websocket-protocol", "", "a,,b", "a, a", "orrery.v1,", "a b", ["chat", "orrery.v1"]],
  ])
    for (const value of values) {
      const step = `${name}: ${JSON.stringify(value)}`.replace(url.port, "PORT");
      await handshake(step, { [name]: value });
    }
  for (const [step, ...protocols] of [
    ["the token as a protocol", "orrery.v1", `orrery.bearer.${token}`],
    ["the token under both names", "orrery.v1", `orrery.bearer.${token}`, `orca.bearer.${token}`],
    ["two tokens", "orrery.v1", `orrery.bearer.${token}`, "orrery.bearer.x"],
    ["an empty token", "orrery.v1", "orrery.bearer."],
    ["the older names", "orca.v1", `orca.bearer.${token}`],
  ])
    await handshake(step, { authorization: undefined, "sec-websocket-protocol": protocols.join(", ") });

  /** Send `bytes` on a new socket, wait for `count` frames, say goodbye, and hear one. */
  const say = async (step, bytes, count = 1, handshake = upgrade()) => {
    const connection = dial(url);
    connection.write(handshake);
    await connection.until(() => read(connection).answers.length > 0);
    const frames = () => framesIn(read(connection).rest);
    const over = () => frames().at(-1)?.first === (0x80 | CLOSE);
    for (const part of [bytes].flat()) {
      connection.write(part);
      // The next part is a packet of its own, so far as a client can have its say in that.
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    await connection.until(() => over() || frames().length >= count);
    if (!over()) connection.write(goodbye(1000));
    await connection.until(over);
    connection.end();
    await connection.until(() => false);
    daemon.record(step, { frames: frames(), silent: connection.silent });
  };
  const ask = (id = 1) => JSON.stringify({ kind: "request", id, method: "nothing.here" });
  const [begun, rest] = [ask().slice(0, 9), ask().slice(9)];
  const whole = frame(TEXT, ask());

  await say("a request", whole);
  await say("a request in one write with the handshake", [], 1, Buffer.concat([Buffer.from(upgrade()), whole]));
  await say("a request over HTTP/1.0", whole, 1, upgrade({}, "GET /socket HTTP/1.0"));
  // The announced body never comes: what follows is frames already.
  await say("a request behind a handshake with a length", whole, 1, upgrade({ "content-length": "5" }));
  await say("a request behind a handshake in chunks", whole, 1, upgrade({ "transfer-encoding": "chunked" }));
  await say("a binary request", frame(BINARY, ask()));
  await say("binary that is not UTF-8", frame(BINARY, Buffer.from([0xff, 0xfe])));
  await say("three requests in one write", Buffer.concat([1, 2, 3].map((id) => frame(TEXT, ask(id)))), 3);
  await say("a frame in three writes", [whole.subarray(0, 3), whole.subarray(3, 20), whole.subarray(20)]);
  await say("a request in two frames", [frame(TEXT, begun, { last: false }), frame(0, rest)]);
  await say("a ping between two frames", [frame(TEXT, begun, { last: false }), frame(PING, "x"), frame(0, rest)], 2);
  await say("a character in two frames", [
    frame(TEXT, Buffer.from([0xe2, 0x82]), { last: false }),
    frame(0, Buffer.from([0xac])),
  ]);
  await say("a request of 2 MB", frame(TEXT, " ".repeat(2_000_000) + ask()));
  await say("pings", Buffer.concat([frame(PING), frame(PING, "ping"), frame(PING, "x".repeat(125))]), 3);
  await say("a pong that nobody asked for", Buffer.concat([frame(PONG, "x"), whole]));

  for (const [code, reason] of [[1000], [1000, "done"], [1001], [1012], [3000], [4999]])
    await say(`the goodbye ${code} ${reason ?? ""}`, goodbye(code, reason));
  await say("a goodbye without a code", frame(CLOSE));
  await say("a request behind the goodbye", Buffer.concat([goodbye(1000), whole]));
}
