/** The WebSocket: requests, subscriptions, what is pushed, and messages it must refuse. */
export const about = "requests, subscriptions and refusals over the WebSocket";

export async function run(daemon) {
  const socket = await daemon.socket("a socket", { protocols: ["orrery.v1"] });
  let id = 0;
  const ask = async (method, params) => {
    await socket.request(++id, method, params);
    socket.drain(`over the socket: ${method} ${JSON.stringify(params) ?? ""}`);
  };
  await ask("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await ask("runs.list", { limit: 1 });
  await ask("nothing.here", {});
  for (const params of [
    undefined,
    {},
    { runId: 7 },
    { runId: "none" },
    { extra: 1 },
    { events: true },
    { runs: ["none"] },
  ])
    await ask("subscribe", params);
  for (const params of [undefined, {}, { subscriptionId: "none" }, { subscriptionId: 1 }])
    await ask("unsubscribe", params);
  for (const text of [
    "",
    "hello",
    "[]",
    "null",
    "{}",
    // JSON.parse refuses a byte order mark, and Buffer.toString keeps it.
    '\ufeff{"kind":"request","id":0,"method":"nothing.here"}',
    '{"kind":"request","method":"hello"}',
    '{"kind":"response","id":1,"ok":true}',
  ]) {
    socket.send(text);
    // A daemon may answer or say nothing. The next answer shows it has read this one.
    await ask("runs.list", { limit: 0 });
  }
  for (const bytes of [Buffer.from([0, 1, 2]), Buffer.from('{"kind":"request","id":0,"method":"nothing.here"}')]) {
    socket.send(bytes);
    await ask("runs.list", { limit: 0 });
  }
  socket.close(1000, "done");
  await socket.wait((message) => message.closed !== undefined);
  socket.drain("the socket closes");
}
