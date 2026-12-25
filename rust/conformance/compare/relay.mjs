/**
 * The push relay as a stand-in on this machine: it takes the alerts that a daemon sends for its phones, and
 * answers each phone's as the scenario said it would.
 */
import { mkdirSync } from "node:fs";
import { createServer } from "node:https";
import { gzipSync } from "node:zlib";
import { headersOf } from "./daemon.mjs";
import { certificate } from "./judge.mjs";

const status = (code, said, more = {}) => ({ code, said, ...more });
const again = (after) => status(429, { status: "rate-limited" }, { headers: { "retry-after": after } });
const long = (length) => `{"status":"expired"${" ".repeat(length - 20)}}`;

/** What the relay may answer, by name. `said` is a value, or the text itself. */
export const ANSWERS = {
  accepted: status(200, { status: "accepted" }),
  created: status(201, "Fine."),
  "no-content": status(204, ""),
  "accepted-expired": status(200, { status: "expired" }),
  "accepted-long": status(200, long(1_025)),
  moved: status(302, "", { headers: { location: "/v1/push" } }),
  "moved-for-good": status(308, "", { headers: { location: "/v1/push" } }),
  "bad-request": status(400, { status: "invalid" }),
  unauthorized: status(401, { status: "unauthorized" }),
  "not-found": status(404, "<h1>No</h1>", { headers: { "content-type": "text/html" } }),
  gone: status(410, { status: "unregistered" }),
  "gone-long": status(410, long(1_025)),
  "unprocessable-plain": status(422, "expired"),
  "unprocessable-other": status(422, { status: "invalid" }),
  expired: status(422, { status: "expired" }),
  "expired-longest": status(422, long(1_024)),
  "expired-too-long": status(422, long(1_025)),
  "expired-too-long-unsaid": status(422, long(1_025), { chunked: true }),
  "expired-marked": status(422, '\ufeff{"status":"expired"}'),
  "expired-doubled": status(422, '{"status":"invalid","status":"expired"}'),
  "expired-list": status(422, [{ status: "expired" }]),
  "expired-zipped": status(422, { status: "expired" }, { bytes: gzipSync, headers: { "content-encoding": "gzip" } }),
  "expired-broken": status(422, { status: "expired" }, { headers: { "content-encoding": "gzip" } }),
  "again-in-7": again("7"),
  "again-in-7-spaced": again("  7.5 "),
  "again-in-1": again("1"),
  "again-in-hex": again("0x8"),
  "again-later": again("Fri, 01 Jan 2100 00:00:00 GMT"),
  "again-never": again("-9"),
  "again-in-a-day": again("86400"),
  "again-twice": again(["6", "9"]),
  "again-503": status(503, "", { headers: { "retry-after": "6" } }),
  "again-long": status(500, long(5_000), { headers: { "retry-after": "8" } }),
  "server-error": status(500, { status: "expired" }),
  "bad-gateway": status(502, "<h1>Bad gateway</h1>"),
  "not-configured": status(503, { status: "provider-not-configured" }),
  "not-configured-again": status(503, { status: "provider-not-configured" }, { headers: { "retry-after": "6" } }),
  rejected: status(503, { status: "provider-rejected", more: [1] }),
  "rejected-number": status(503, { status: 7 }),
  "rejected-null": status(503, "null"),
  "rejected-long": status(503, `{"status":"provider-rejected"${" ".repeat(1_000)}}`),
  "hangs-up": status(200, "", { cut: "before" }),
  "breaks-off": status(200, { status: "accepted" }, { cut: "midway" }),
  silent: status(200, "", { wait: true }),
};

/**
 * Start it. An alert is known by the token it is for: `expect(token, plays)` says how those for `token` are
 * answered in turn, each by the name of an answer, or by a function that is given the alert and says one. What
 * is over after that is accepted. `look(token)` is taken down with each alert as it comes.
 */
export async function openRelay({ dir, look }) {
  mkdirSync(dir, { recursive: true });
  const authority = certificate(dir, "the relay's authority");
  const { key, cert } = certificate(dir, "the relay", authority);
  const phones = new Map();
  let wake = () => {};
  const answer = async (request, response) => {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = Buffer.concat(chunks).toString("utf8");
    const { token } = JSON.parse(body);
    const phone = phones.get(token) ?? { plays: [], came: [] };
    phones.set(token, phone);
    // Node's fetch also takes `br`.
    const headers = headersOf(request.rawHeaders).map((line) => line.replace("encoding: br, ", "encoding: "));
    // The body as text, since the relay takes exactly these members.
    const came = { method: request.method, url: request.url, headers, body };
    phone.came.push({ ...came, seen: look(token) });
    const next = phone.plays.shift() ?? "accepted";
    wake();
    const name = typeof next === "function" ? await next(came) : next;
    phone.came.at(-1).answered = name;
    const { code, said, headers: more, cut, wait, chunked, bytes: written = (plain) => plain } = ANSWERS[name];
    if (cut === "before") request.socket.destroy();
    if (cut === "before" || wait) return void wake();
    const bytes = written(Buffer.from(typeof said === "string" ? said : JSON.stringify(said)));
    const usual = { "content-type": "application/json", ...(!chunked && { "content-length": bytes.length }) };
    response.writeHead(code, { ...usual, ...more });
    if (cut) response.write(bytes.subarray(0, 5), () => request.socket.destroy());
    else response.end(bytes);
    wake();
  };
  const server = createServer({ key, cert }, (request, response) => void answer(request, response));
  // One that does not trust the certificate ends the connection, which is no trouble of the server's.
  server.on("tlsClientError", () => {});
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return {
    certificate: authority.file,
    url: `https://127.0.0.1:${server.address().port}`,
    expect: (token, plays) => void phones.set(token, { came: [], ...phones.get(token), plays: [...plays] }),
    /** The alerts for `token` so far, which are then forgotten. */
    take: (token) => phones.get(token)?.came.splice(0) ?? [],
    came: (token) => phones.get(token)?.came.length ?? 0,
    /** Resolves with whether `done()` came to hold, which is asked again with each alert. */
    async until(done, timeoutMs = 90_000) {
      for (const end = Date.now() + timeoutMs; !done();) {
        if (Date.now() > end) return false;
        await new Promise((resolve) => {
          wake = resolve;
          setTimeout(resolve, 200);
        });
      }
      return true;
    },
    close() {
      server.closeAllConnections();
      server.close();
    },
  };
}
