// A program that speaks the plugin host's frames: what it does is chosen by each call's method. A test adds
// methods of its own as the text of a JavaScript object, the second argument.
const frame = (kind, payload) => {
  const header = Buffer.alloc(5);
  header.writeUInt32BE(payload.length);
  header[4] = kind;
  process.stdout.write(Buffer.concat([header, payload]));
};
const say = (message) => frame(0, Buffer.from(JSON.stringify(message)));
const bytes = (stream, data) => {
  const name = Buffer.alloc(4);
  name.writeUInt32BE(stream);
  frame(1, Buffer.concat([name, Buffer.from(data)]));
};

const [mode, own] = process.argv.slice(2);
if (mode === "silent") process.exit(3);
say({ op: "ready", protocol: mode === "newer" ? 2 : 1 });

const cancelled = [];
const answers = new Map();
let calls = 0;
const ask = (method, params) => {
  const id = ++calls;
  say({ op: "call", id, method, params });
  return { id, answer: new Promise((resolve) => answers.set(id, resolve)) };
};

const methods = {
  echo: (params) => params,
  nothing: () => undefined,
  refuse: () => {
    throw { kind: "orrery", code: "NOT_SUPPORTED", message: "not here", details: { why: "test" } };
  },
  whenCancelled: (_params, id) => new Promise((resolve) => cancelled.push([id, resolve])),
  askTwice: async () => {
    const first = ask("daemon.add", { a: 1, b: 2 });
    const second = ask("daemon.add", { a: 3, b: 4 });
    return [await first.answer, await second.answer];
  },
  askUnknown: () => ask("daemon.none", {}).answer,
  askAndCancel: async () => {
    const call = ask("daemon.wait", {});
    say({ op: "cancel", id: call.id, reason: "not any more" });
    return call.answer;
  },
  streamBeforeAnswer: () => {
    bytes(7, "one ");
    bytes(7, "two");
    bytes(7, "");
    return 7;
  },
  busy: ({ ms }) => {
    const until = Date.now() + ms;
    while (Date.now() < until);
    return "done";
  },
  garble: () => void process.stdout.write("this is no frame at all"),
  exit: () => process.exit(0),
};

/** The value the daemon answers with. Its error is thrown as it came, so it goes back the same. */
const get = async (method, params) => {
  const { op, value, error } = await ask(method, params).answer;
  if (op === "error") throw error;
  return value;
};
/** The reason that call `id` is cancelled with. */
const cancellation = (id) => new Promise((resolve) => cancelled.push([id, resolve]));
const notify = (method, params) => say({ op: "notify", method, params });
if (own) {
  const tools = { ask, get, cancellation, notify, say };
  Object.assign(methods, new Function(...Object.keys(tools), `return (${own});`)(...Object.values(tools)));
}

const received = new Map();
async function hear(message) {
  if (message.op === "cancel") {
    const found = cancelled.find(([id]) => id === message.id);
    found?.[1](message.reason);
  } else if (message.op === "result" || message.op === "error") {
    answers.get(message.id)?.(message);
  } else if (message.op === "notify") {
    say({ op: "notify", method: "told", params: message });
  } else if (message.op === "call") {
    try {
      const value = await methods[message.method](message.params, message.id);
      say({ op: "result", id: message.id, value });
    } catch (thrown) {
      const { name, message: text } = thrown;
      const error = thrown instanceof Error ? { kind: "error", name, message: text } : thrown;
      say({ op: "error", id: message.id, error });
    }
  }
}

let input = Buffer.alloc(0);
process.stdin.on("data", (chunk) => {
  input = Buffer.concat([input, chunk]);
  while (input.length >= 5 && input.length >= 5 + input.readUInt32BE(0)) {
    const payload = input.subarray(5, 5 + input.readUInt32BE(0));
    const kind = input[4];
    input = input.subarray(5 + payload.length);
    if (kind === 0) void hear(JSON.parse(payload.toString()));
    else {
      // Streams come back in capitals.
      const stream = payload.readUInt32BE(0);
      received.set(stream, (received.get(stream) ?? 0) + payload.length - 4);
      bytes(stream, payload.subarray(4).toString().toUpperCase());
    }
  }
});
if (mode !== "stubborn") process.stdin.on("end", () => process.exit(0));
else setInterval(() => {}, 1000);
