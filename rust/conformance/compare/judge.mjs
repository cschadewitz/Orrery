/**
 * The API of a judge of plain-language rules, as a stand-in on this machine. What it answers goes by the word after
 * `play-` in the action it is shown, such as the name of the file to be read: `play-covered.md`.
 */
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:https";
import { join } from "node:path";
import { gzipSync } from "node:zlib";
import { headersOf } from "./daemon.mjs";

const SCHEMA = "orca-plain-rule-verdict/v1"; // rename-keep: the judge's wire format keeps its pre-rename name

const say =
  (verdict, reasonCode, change = (said) => said) =>
  (frame) =>
    change(
      {
        schema: SCHEMA,
        requestId: frame.requestId,
        verdicts: frame.rules.map(({ id, revision }) => ({ ruleId: id, ruleRevision: revision, verdict, reasonCode })),
      },
      frame,
    );
const covered = (change) => say("covered", "matches-criterion", change);
/** Every verdict changed alike. */
const each = (change) => covered((said) => ({ ...said, verdicts: said.verdicts.map(change) }));
const text = (write) => (frame) => ({ text: write(JSON.stringify(covered()(frame))) });
/** The message of the API around a good answer, changed. */
const message = (change) => (frame) => ({ said: covered()(frame), message: change });
const http = (more) => (frame) => ({ said: covered()(frame), ...more });

/** What it can say, given the rules and the request it was shown: a verdict, or a `text` in its place. */
export const VERDICTS = {
  covered: covered(),
  not: say("not-covered", "outside-criterion"),
  excluded: say("not-covered", "excluded-by-criterion"),
  unsure: say("unsure", "action-ambiguous"),
  unclear: say("unsure", "criterion-ambiguous"),
  // The first rule says no, the others say yes.
  mixed: covered(({ verdicts: [first, ...rest], ...said }) => ({
    ...said,
    verdicts: [{ ...first, verdict: "not-covered", reasonCode: "outside-criterion" }, ...rest],
  })),

  // Well-formed, and not an answer to what was asked.
  misfit: say("covered", "outside-criterion"),
  approved: say("approved", "matches-criterion"),
  reasoned: say("covered", "It is only a test."),
  "other-request": covered((said) => ({ ...said, requestId: "7f7ad5c5-6f0c-4b71-9a43-000000000000" })),
  "other-schema": covered((said) => ({ ...said, schema: `${SCHEMA}1` })),
  "other-rule": each((one) => ({ ...one, ruleId: `${one.ruleId}0` })),
  "other-revision": each((one) => ({ ...one, ruleRevision: `${one.ruleRevision}0` })),
  nothing: covered((said) => ({ ...said, verdicts: [] })),
  twice: covered((said) => ({ ...said, verdicts: [...said.verdicts, said.verdicts[0]] })),
  fewer: covered((said) => ({ ...said, verdicts: said.verdicts.slice(1) })),
  reversed: covered((said) => ({ ...said, verdicts: said.verdicts.toReversed() })),
  more: covered((said) => ({ ...said, note: "Sure." })),
  "more-each": each((one) => ({ ...one, confidence: 1 })),
  turned: covered(({ schema, ...said }) => ({ ...said, schema })),
  "turned-each": each(({ ruleId, ...one }) => ({ ...one, ruleId })),
  typed: each((one) => ({ ...one, reasonCode: null })),

  // The words of a model.
  prose: text(() => "Yes, your rule covers this."),
  fenced: text((json) => `\`\`\`json\n${json}\n\`\`\``),
  spaced: text((json) => `\n ${JSON.stringify(JSON.parse(json), undefined, "\t")}\r\n`),
  escaped: text((json) => json.replace('"covered"', '"\\u0063overed"')),
  doubled: text((json) => json.replace('"schema":', '"schema":"other","schema":')),
  number: text((json) => json.replace(/}$/, ',"note":1.0}')),
  tail: text((json) => `${json} {}`),
  marked: text((json) => `\ufeff${json}`),
  long: text((json) => json + " ".repeat(20_000)),
  empty: text(() => ""),
};

export const ANSWERS = {
  ...VERDICTS,

  // The message of the API around them.
  thinking: message((said) => ({
    ...said,
    content: [
      { type: "thinking", thinking: "Hm.", signature: "s" },
      { type: "redacted_thinking", data: "d" },
    ].concat(said.content),
  })),
  two: message((said) => ({ ...said, content: [...said.content, ...said.content] })),
  tool: message((said) => ({
    ...said,
    content: [...said.content, { type: "tool_use", id: "t", name: "n", input: {} }],
  })),
  refused: message((said) => ({ ...said, stop_reason: "refusal" })),
  short: message((said) => ({ ...said, stop_reason: "max_tokens" })),
  stopped: message((said) => ({ ...said, stop_reason: "stop_sequence" })),
  user: message((said) => ({ ...said, role: "user" })),
  error: message(() => ({ type: "error", error: { type: "overloaded_error", message: "Overloaded" } })),
  bare: message((said) => ({ ...said, content: said.content[0].text })),
  list: message((said) => [said]),
  null: message(() => null),

  // The same of an API like OpenAI's.
  "chat-two": message((said) => ({ ...said, choices: [...said.choices, ...said.choices] })),
  ...Object.fromEntries(
    Object.entries({
      "chat-refused": { refusal: "I cannot." },
      "chat-refused-empty": { refusal: "" },
      "chat-agreed": { refusal: null, tool_calls: [], function_call: null },
      "chat-tools": { tool_calls: [{ id: "c" }] },
      "chat-tools-odd": { tool_calls: {} },
      "chat-function": { function_call: {} },
      "chat-user": { role: "user" },
      "chat-parts": { content: [{ type: "text", text: "{}" }] },
    }).map(([name, more]) => [
      name,
      message((said) => ({
        ...said,
        choices: said.choices.map((one) => ({ ...one, message: { ...one.message, ...more } })),
      })),
    ]),
  ),
  ...Object.fromEntries(
    ["length", "content_filter", "tool_calls"].map((why) => [
      `chat-${why}`,
      message((said) => ({ ...said, choices: said.choices.map((one) => ({ ...one, finish_reason: why })) })),
    ]),
  ),

  // And how it arrives.
  "status-201": http({ status: 201 }),
  "status-204": http({ status: 204, body: "" }),
  "status-302": http({ status: 302, headers: { location: "/v1/messages" } }),
  "status-401": http({ status: 401 }),
  "status-429": http({ status: 429, headers: { "retry-after": "1" } }),
  "status-500": http({ status: 500 }),
  charset: http({ headers: { "content-type": "Application/JSON ; charset=utf-8" } }),
  html: http({ headers: { "content-type": "text/html" } }),
  jsonp: http({ headers: { "content-type": "application/jsonp" } }),
  untyped: http({ headers: { "content-type": undefined } }),
  zipped: http({ headers: { "content-encoding": "gzip" }, bytes: gzipSync }),
  "zipped-unsaid": http({ bytes: gzipSync }),
  identity: http({ headers: { "content-encoding": "Identity" } }),
  "broken-text": http({ bytes: (body) => Buffer.concat([body.subarray(0, -1), Buffer.from([0x20, 0xff, 0x7d])]) }),
  "marked-body": http({ bytes: (body) => Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), body]) }),
  huge: http({ bytes: (body) => Buffer.concat([body, Buffer.alloc(2_000_000, " ")]) }),
  "huge-unsaid": http({ bytes: (body) => Buffer.concat([body, Buffer.alloc(2_000_000, " ")]), chunked: true }),
  chunked: http({ chunked: true }),
  "not-json": http({ body: "Bad gateway" }),
  gone: http({ cut: "before" }),
  half: http({ cut: "midway" }),
  silent: http({ wait: "before" }),
  trickle: http({ wait: "midway" }),
};

/** What the API wraps an answer in. */
const wrapped = (path, answer) =>
  path.includes("chat")
    ? {
        id: "chatcmpl-1",
        object: "chat.completion",
        model: "stand-in",
        choices: [{ index: 0, message: { role: "assistant", content: answer }, finish_reason: "stop" }],
      }
    : {
        id: "msg_1",
        type: "message",
        role: "assistant",
        model: "stand-in",
        content: [{ type: "text", text: answer }],
        stop_reason: "end_turn",
        usage: { input_tokens: 1, output_tokens: 1 },
      };

/**
 * A certificate for 127.0.0.1 and its key, new in `dir`: signed by `by`, if that is given, or by itself. The
 * `openssl` of macOS is LibreSSL, whose `req` signs with no other key, so `x509` does that.
 */
export function certificate(dir, name, by) {
  const [key, cert, asked] = ["key", "crt", "csr"].map((kind) => join(dir, `${name}.${kind}`));
  const openssl = (...args) => execFileSync("openssl", args, { stdio: ["ignore", "ignore", "pipe"] });
  const made = [
    "-newkey",
    "ec",
    "-pkeyopt",
    "ec_paramgen_curve:P-256",
    "-nodes",
    "-keyout",
    key,
    "-subj",
    `/CN=${name}`,
  ];
  const address = "subjectAltName=IP:127.0.0.1";
  if (by) {
    openssl("req", "-new", ...made, "-out", asked);
    writeFileSync(`${asked}.ext`, `${address}\nbasicConstraints=critical,CA:FALSE\n`);
    const authority = ["-CA", by.file, "-CAkey", by.keyFile, "-set_serial", `0x${randomBytes(8).toString("hex")}`];
    openssl("x509", "-req", "-in", asked, "-out", cert, "-days", "2", "-extfile", `${asked}.ext`, ...authority);
  } else openssl("req", "-x509", ...made, "-out", cert, "-days", "2", "-addext", address);
  return { key: readFileSync(key), cert: readFileSync(cert), file: cert, keyFile: key };
}

/**
 * Start it. `record` is given each request, and `during[name]`, if there is one, runs before `play-<name>` is
 * answered as covered. Its `certificate` is a file with the authority that a client has to trust, which is its own
 * certificate if it is `alone`.
 */
export async function openJudge({ dir, name, record, during = {}, alone = false }) {
  mkdirSync(dir, { recursive: true });
  const authority = alone ? undefined : certificate(dir, `${name}'s authority`);
  const { key, cert, file } = certificate(dir, name, authority);
  let asked = 0;
  const answer = async (request, response) => {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = Buffer.concat(chunks).toString("utf8");
    asked++;
    // As text, since how it is written is part of what a rule's owner agreed to have sent.
    record(`${name} is asked`, {
      method: request.method,
      url: request.url,
      headers: headersOf(request.rawHeaders),
      body,
    });
    const frame = JSON.parse(JSON.parse(body).messages.at(-1).content);
    const play = /play-([\w-]+)/.exec(JSON.stringify(frame.action))?.[1] ?? "covered";
    if (during[play]) await during[play]();
    const made = (ANSWERS[play] ?? ANSWERS.covered)(frame);
    const { said = made, message: change = (whole) => whole, headers, status = 200, cut, wait, chunked } = made;
    const whole = change(wrapped(request.url, made.text ?? JSON.stringify(said)));
    const plain = Buffer.from(made.body ?? JSON.stringify(whole));
    const bytes = made.bytes?.(plain) ?? plain;
    if (cut === "before") return request.socket.destroy();
    if (wait === "before") return;
    const all = { "content-type": "application/json", ...(!chunked && { "content-length": bytes.length }), ...headers };
    response.writeHead(status, Object.fromEntries(Object.entries(all).filter(([, value]) => value !== undefined)));
    if (cut || wait) response.write(bytes.subarray(0, 20), () => cut && request.socket.destroy());
    else response.end(bytes);
  };
  const server = createServer({ key, cert }, (request, response) => void answer(request, response));
  // One that does not trust the certificate ends the connection, which is no trouble of the server's.
  server.on("tlsClientError", () => {});
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return {
    certificate: authority?.file ?? file,
    at: (path) => `https://127.0.0.1:${server.address().port}${path}`,
    asked: () => asked,
    close() {
      server.closeAllConnections();
      server.close();
    },
  };
}
