/** Bytes on a TCP connection that no HTTP library would send, and what comes back. */
import { connect } from "node:net";

export const about = "requests written byte by byte: request lines, headers, bodies, and what follows a refusal";

const ANSWER_MS = 20_000;

/** A TCP connection to `url`, and what has come back on it. */
export function dial(url) {
  const socket = connect({ port: Number(url.port), host: url.hostname, allowHalfOpen: true });
  const line = { bytes: Buffer.alloc(0), ended: false };
  let wake = () => {};
  const change = (ended) => {
    line.ended ||= ended;
    wake();
  };
  socket.on("data", (chunk) => {
    line.bytes = Buffer.concat([line.bytes, chunk]);
    change(false);
  });
  // Closing with something unread resets the connection, and then who looks first sees which of the two.
  socket.on("error", () => change(true));
  socket.on("end", () => change(true));
  /** Until `done()`, or the end of the connection. */
  line.until = async (done) => {
    const timer = setTimeout(() => {
      line.silent = true;
      change(true);
    }, ANSWER_MS);
    while (!line.ended && !done()) await new Promise((resolve) => (wake = resolve));
    clearTimeout(timer);
  };
  line.write = (bytes) => !line.ended && socket.write(bytes);
  line.end = () => socket.end();
  line.hangUp = () => socket.destroy();
  return line;
}

/** The size of the first chunked body in `bytes`, and what it holds; nothing if its end is still to come. */
function chunked(bytes) {
  const parts = [];
  for (let at = 0; ;) {
    const end = bytes.indexOf("\r\n", at);
    if (end < 0) return undefined;
    const size = Number.parseInt(bytes.subarray(at, end).toString(), 16);
    if (bytes.length < end + 2 + size + 2) return undefined;
    parts.push(bytes.subarray(end + 2, end + 2 + size));
    at = end + 2 + size + 2;
    if (size === 0) return { size: at, body: Buffer.concat(parts) };
  }
}

/** Every whole answer in `bytes`, and what is left. One whose length is not said ends with the connection. */
export function read({ bytes, ended }) {
  const answers = [];
  let rest = bytes;
  while (rest.length > 0) {
    const end = rest.indexOf("\r\n\r\n");
    if (end < 0) break;
    const [first, ...lines] = rest.subarray(0, end).toString("latin1").split("\r\n");
    const headers = lines.map((line) => line.replace(/^[^:]*/, (name) => name.toLowerCase())).sort();
    const header = (name) => headers.find((line) => line.startsWith(`${name}: `))?.slice(name.length + 2);
    const [, version, status] = /^(\S+) (.*)$/.exec(first) ?? [];
    const after = rest.subarray(end + 4);
    let found = { size: 0, body: Buffer.alloc(0) };
    if (header("transfer-encoding") === "chunked") found = chunked(after);
    else if (header("content-length") !== undefined) {
      const size = Number(header("content-length"));
      found = after.length < size ? undefined : { size, body: after.subarray(0, size) };
    } else if (!/^1/.test(status)) found = ended ? { size: after.length, body: after } : undefined;
    if (!found) break;
    rest = after.subarray(found.size);
    answers.push({
      // To a client of HTTP/1.0 a server may name its own version or the client's.
      http: version?.startsWith("HTTP/1."),
      status,
      dated: header("date") !== undefined,
      headers: headers.filter((line) => !/^(date|transfer-encoding|content-length):/.test(line)),
      body: found.body.toString("utf8"),
    });
  }
  return { answers, rest };
}

const closes = (answer) => answer?.headers.includes("connection: close");

export async function run(daemon) {
  const { url, token } = daemon;
  const host = `Host: 127.0.0.1:${url.port}\r\n`;
  const auth = `Authorization: Bearer ${token}\r\n`;
  const ask = '{"kind":"request","id":1,"method":"nothing.here"}';
  const get = (line, headers = "") => `${line} HTTP/1.1\r\n${host}${headers}\r\n`;
  const post = (headers, body = "", who = auth) => `POST /rpc HTTP/1.1\r\n${host}${who}${headers}\r\n${body}`;
  const call = post(`Content-Length: ${ask.length}\r\n`, ask);
  const chunk = (text, extension = "") => `${text.length.toString(16)}${extension}\r\n${text}\r\n`;
  const chunks = (body, encoding = "chunked") => post(`Transfer-Encoding: ${encoding}\r\n`, body);

  /**
   * Send each of `parts` once the one before it has an answer, and then ask for the last time: does the
   * connection still serve? A part that gets more than one answer comes with their number.
   */
  const say = async (step, ...parts) => {
    const line = dial(url);
    let expected = 0;
    for (const part of [...parts, get("GET /health", "Connection: close\r\n")]) {
      const [text, count] = Array.isArray(part) ? part : [part, 1];
      expected += count;
      line.write(Buffer.from(text, "latin1"));
      await line.until(() => read(line).answers.length >= expected);
      if (closes(read(line).answers.at(-1))) await line.until(() => false);
      if (line.ended) break;
    }
    line.hangUp();
    const { answers, rest } = read(line);
    daemon.record(step, { answers, rest: rest.toString("latin1"), ended: line.ended, silent: line.silent });
  };

  await say("a request", get("GET /health"));
  await say("connection: keep-alive", get("GET /health", "Connection: keep-alive\r\n"));
  await say("connection: close, in a list", get("GET /health", "Connection: x, Close\r\n"));
  await say("HTTP/1.0", "GET /health HTTP/1.0\r\n\r\n");
  await say("HTTP/1.0 and keep-alive", "GET /health HTTP/1.0\r\nConnection: keep-alive\r\n\r\n");
  await say("a call of HTTP/1.0", call.replace("HTTP/1.1", "HTTP/1.0"));
  await say("two requests in one write", [get("GET /health") + call, 2]);
  await say("empty lines before a request", `\r\n\r\n${get("GET /health")}`);

  // The request line.
  for (const line of [
    "PROPFIND /health",
    "TRACE /health",
    "QUERY /health",
    "FROB /health",
    "get /health",
    "GETS /health",
    "CONNECT 127.0.0.1:1",
    "OPTIONS *",
    `GET http://127.0.0.1:${url.port}/health`,
    "GET http://example.com/health",
    "GET health",
    "GET ?",
    "GET /he alth",
    "GET /h\xe9",
    "GET /health\x01",
    ...["?a?b", "#a", "/", ";a", "%", "%zz", '"', "<>", "|", "\\", "^", "`", "{}"].map((end) => `GET /health${end}`),
    "GET //health",
    "GET /%68ealth",
  ])
    await say(JSON.stringify(line.replace(url.port, "PORT")), get(line));
  for (const [step, bytes] of [
    ["HTTP/1.2", get("GET /health").replace("1.1", "1.2")],
    ["the beginning of HTTP/2", "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"],
    ["the beginning of TLS", "\x16\x03\x01\x00\xa5\x01\x00\x00\xa1\x03\x03"],
    ["no request at all", "hello there\r\n\r\n"],
    ["bare line feeds", get("GET /health").replaceAll("\r\n", "\n")],
  ])
    await say(step, bytes);

  // The headers.
  await say("no host", "GET /health HTTP/1.1\r\n\r\n");
  await say("two hosts", get("GET /health", host));
  for (const header of [
    "nonsense",
    "X-A : 1",
    " X-A: 1",
    "X-A: 1\r\n 2",
    "X-A: 1\n2",
    "X-A: a\0b",
    "X-A: a\x01b",
    "X-A: \x7f",
    "X-A: \xe9",
    "X-A:",
    "X(A): 1",
    ": 1",
  ])
    await say(`the header ${JSON.stringify(header)}`, get("GET /health", `${header}\r\n`));
  // Node counts the target, the names and the values, and takes less than 16 KiB of them.
  const others = "/health".length + host.replace(/: |\r\n/g, "").length + "X".length;
  for (const [step, length] of [
    ["a long header", 8000],
    ["the longest header that fits", 16 * 1024 - others - 1],
    ["a header one byte longer", 16 * 1024 - others],
    ["a header that is much longer", 17_000],
  ])
    await say(step, get("GET /health", `X: ${"a".repeat(length)}\r\n`));
  await say("a target over the limit", get(`GET /health?${"a".repeat(17_000)}`));
  for (const count of [999, 1000]) await say(`${count} more headers`, get("GET /health", "a:1\r\n".repeat(count)));

  // The body's length.
  await say("a call, then another", call, call);
  await say("a call that is refused, then another", call.replace(token, "x"), call);
  for (const [step, headers] of [
    ["two equal lengths", `Content-Length: ${ask.length}\r\nContent-Length: ${ask.length}\r\n`],
    ["two lengths", `Content-Length: ${ask.length}\r\nContent-Length: 1\r\n`],
    ["a list of lengths", `Content-Length: ${ask.length}, ${ask.length}\r\n`],
    ["a negative length", "Content-Length: -1\r\n"],
    ["a length with a plus", `Content-Length: +${ask.length}\r\n`],
    ["no digits as the length", "Content-Length:\r\n"],
    ["a length and chunks", `Content-Length: ${ask.length}\r\nTransfer-Encoding: chunked\r\n`],
    ["an encoded body", `Content-Encoding: gzip\r\nContent-Length: ${ask.length}\r\n`],
  ])
    await say(step, post(headers, ask));
  await say("no length and no body", post(""));
  for (const encoding of [
    "chunked",
    "Chunked ",
    "gzip, chunked",
    ", chunked",
    "gzip",
    "chunked, gzip",
    "chunked,",
    "chunked, chunked",
    // To Node 24.24, with its llhttp 9.5, a tab behind the word is space. Those before see another word there.
    ...(/^9\.[0-4]\./.test(process.versions.llhttp) ? [] : ["chunked\t", "gzip, chunked \t", "chunked\t, chunked"]),
    "xchunked",
    '"chunked"',
    "",
  ])
    await say(`transfer-encoding: ${JSON.stringify(encoding)}`, chunks(`${chunk(ask)}0\r\n\r\n`, encoding));
  for (const extension of [
    ";a",
    ";a=b;c",
    ';a="b;\\""',
    ";a=",
    ";",
    "; a",
    " ;a",
    ";a=b c",
    ';a="b',
    ';a="b"c',
    ";a\x01",
  ])
    await say(`a chunk with ${JSON.stringify(extension)}`, chunks(`${chunk(ask, extension)}0\r\n\r\n`));
  for (const trailer of ["X-A: 1", "nonsense", ": 1", "Content-Length: 5", "Transfer-Encoding: chunked"])
    await say(`the trailer ${JSON.stringify(trailer)}`, chunks(`${chunk(ask)}0\r\n${trailer}\r\n\r\n`));
  for (const [step, body] of [
    ["in two parts", `${chunk(ask.slice(0, 20))}${chunk(ask.slice(20))}0\r\n\r\n`],
    ["of no size", `\r\n${ask}\r\n0\r\n\r\n`],
    ["of a size that is no number", `zz\r\n${ask}\r\n0\r\n\r\n`],
    ["of a size beyond any", `${"1".repeat(17)}\r\n${ask}\r\n0\r\n\r\n`],
    ["longer than they say", `${(ask.length - 1).toString(16)}\r\n${ask}\r\n0\r\n\r\n`],
    ["with bare line feeds", `${chunk(ask)}0\r\n\r\n`.replaceAll("\r\n", "\n")],
  ])
    await say(`chunks ${step}`, chunks(body));

  // Bodies that nobody reads, and what comes behind them.
  await say("a body where none belongs", get("GET /health", "Content-Length: 3\r\n") + "abc");
  await say("a body for nobody", get("POST /nothing", "Content-Length: 3\r\n") + "abc");
  await say("chunks for nobody", get("POST /nothing", "Transfer-Encoding: chunked\r\n") + `${chunk(ask)}0\r\n\r\n`);
  await say("a body over the limit", post("Content-Length: 1000001\r\n", " ".repeat(1_000_001)));
  await say("chunks over the limit", chunks(`${chunk(" ".repeat(1_000_001))}0\r\n\r\n`));
  await say("a body that is waited for", post(`Expect: 100-continue\r\nContent-Length: ${ask.length}\r\n`), ask);
  for (const headers of [`Content-Length: ${ask.length}\r\n`, "Transfer-Encoding: chunked\r\n"]) {
    const body = headers.startsWith("T") ? `${chunk(ask)}0\r\n\r\n` : ask;
    await say(`another expectation, with ${headers.trim()}`, post(`Expect: nothing\r\n${headers}`, body));
  }

  // Who asks, and from where.
  for (const name of [
    "localhost.",
    "LOCALHOST",
    "127.1",
    "2130706433",
    "127.0.0.2",
    "0.0.0.0",
    "[::1]",
    "::1",
    "[::ffff:127.0.0.1]",
    "127.0.0.1:99999",
    "127.0.0.1:x",
    "a@127.0.0.1",
    "127.0.0.1/x",
    "example.com#@127.0.0.1",
    "127.0.0.1, example.com",
    "%31%32%37.0.0.1",
    " ",
    "",
  ])
    await say(`the host ${JSON.stringify(name)}`, call.replace(host, `Host: ${name}\r\n`));
  for (const query of ["token=x", "TOKEN=x", "a=1&Access_Token", "%74oken=x", "keys=1", ";token=1", "a=1#token=1"])
    await say(`the query ${query}`, call.replace("/rpc", `/rpc?${query}`));
  await say("two authorizations", call.replace(auth, `${auth}Authorization: Bearer x\r\n`));
  await say("two authorizations, the wrong one first", call.replace(auth, `Authorization: Bearer x\r\n${auth}`));
  await say("a tab after the scheme", call.replace("Bearer ", "Bearer\t"));
  await say("spaces around the authorization", call.replace(`Bearer ${token}`, `  Bearer ${token}  `));
  await say("a comma behind the token", call.replace(token, `${token},x`));
  await say("two origins", call.replace(auth, `${auth}Origin: null\r\nOrigin: null\r\n`));
  await say("an empty origin", call.replace(auth, `${auth}Origin:\r\n`));

  // Other protocols where there is no socket.
  await say("an upgrade to HTTP/2", call.replace(auth, `${auth}Connection: Upgrade\r\nUpgrade: h2c\r\n`));
  await say("an upgrade without its connection header", call.replace(auth, `${auth}Upgrade: h2c\r\n`));
  await say("a connection without its upgrade header", call.replace(auth, `${auth}Connection: Upgrade\r\n`));
}
