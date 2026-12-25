/** The transport itself: routes, headers, authentication, envelopes and what is refused how. */
export const about = "routes, authentication, envelopes and the handshake";

export async function run(daemon) {
  const json = { "content-type": "application/json" };
  const auth = { ...json, authorization: `Bearer ${daemon.token}` };
  const hello = (params, id = 1) => JSON.stringify({ kind: "request", id, method: "hello", params });
  const client = "compare/1.0.0";
  const protocol = { major: 2, minor: 0 };

  await daemon.http("GET /health", { method: "GET", path: "/health" });
  await daemon.http("HEAD /health", { method: "HEAD", path: "/health" });
  await daemon.http("POST /health", { path: "/health", headers: json, body: "{}" });
  for (const path of ["/", "/nothing", "/rpc/", "/rpc?x=1", "/dashboard", "/dashboard/", "/session-rpc", "/socket"])
    await daemon.http(`GET ${path}`, { method: "GET", path, headers: auth });
  for (const method of ["GET", "PUT", "DELETE", "OPTIONS", "PATCH"])
    await daemon.http(`${method} /rpc`, { method, headers: auth });

  // Who is asking.
  const body = hello({ protocol, client });
  for (const [step, headers] of [
    ["no credential", json],
    ["an empty bearer", { ...json, authorization: "Bearer " }],
    ["a wrong bearer", { ...json, authorization: "Bearer orrery_not-a-token" }],
    ["basic authentication", { ...json, authorization: "Basic b3JyZXJ5Om9ycmVyeQ==" }],
    ["a lower-case scheme", { ...json, authorization: `bearer ${daemon.token}` }],
    ["two spaces after the scheme", { ...json, authorization: `Bearer  ${daemon.token}` }],
    ["no content type", { authorization: auth.authorization }],
    ["a text content type", { ...auth, "content-type": "text/plain" }],
    ["a content type with a charset", { ...auth, "content-type": "application/json; charset=utf-8" }],
    ["another host", { ...auth, host: "orrery.example" }],
    ["localhost as the host", { ...auth, host: `localhost:${daemon.url.port}` }],
    ["a foreign origin", { ...auth, origin: "https://example.com" }],
    ["its own origin", { ...auth, origin: `http://127.0.0.1:${daemon.url.port}` }],
    ["a null origin", { ...auth, origin: "null" }],
    ["a cross-site fetch", { ...auth, "sec-fetch-site": "cross-site" }],
    ["a forwarded request", { ...auth, "x-forwarded-for": "192.0.2.1", forwarded: "for=192.0.2.1" }],
  ])
    await daemon.http(`hello with ${step}`, { headers, body });

  // What is asked.
  for (const [step, text] of [
    ["nothing", ""],
    ["text that is not JSON", "hello"],
    ["JSON cut short", '{"kind":"request"'],
    ["a list", "[]"],
    ["null", "null"],
    ["a number", "1"],
    ["an empty object", "{}"],
    ["no id", '{"kind":"request","method":"hello"}'],
    ["a null id", '{"kind":"request","id":null,"method":"hello"}'],
    ["a fractional id", '{"kind":"request","id":1.5,"method":"hello"}'],
    ["a text id", '{"kind":"request","id":"abc","method":"nothing"}'],
    ["an empty text id", '{"kind":"request","id":"","method":"nothing"}'],
    ["an unknown kind", '{"kind":"ask","id":1,"method":"hello"}'],
    ["a response", '{"kind":"response","id":1,"ok":true,"result":{}}'],
    ["a notification", '{"kind":"notification","method":"run.changed","params":{}}'],
    ["an unknown method", '{"kind":"request","id":1,"method":"runs.destroy"}'],
    ["a prototype's name as the method", '{"kind":"request","id":1,"method":"constructor"}'],
    ["an empty method", '{"kind":"request","id":1,"method":""}'],
    ["a number as the method", '{"kind":"request","id":1,"method":7}'],
    ["an extra field", '{"kind":"request","id":1,"method":"runs.list","params":{},"extra":true}'],
    ["a repeated field", '{"kind":"request","id":1,"id":2,"method":"runs.destroy"}'],
    ["a byte order mark", '\ufeff{"kind":"request","id":1,"method":"runs.destroy"}'],
    ["a lone surrogate", '{"kind":"request","id":"\\ud800","method":"runs.destroy"}'],
    ["bytes that are not UTF-8", Buffer.from([0x22, 0xff, 0xfe, 0x22])],
    ["a big number as the id", '{"kind":"request","id":9007199254740993,"method":"runs.destroy"}'],
    ["as many bytes as fit", '{"kind":"request","id":1,"method":"runs.destroy"}'.padEnd(1_000_000)],
  ])
    await daemon.http(`a body of ${step}`, { headers: auth, body: text });
  // The daemon stops reading and answers 413, and a client still writing may see only the hang-up.
  const tooBig = await daemon.exchange({ headers: auth, body: " ".repeat(1_000_001) });
  daemon.record("a body one byte past the limit", { refused: tooBig.hungUp !== undefined || tooBig.status === 413 });

  for (const [step, params] of [
    ["nothing", undefined],
    ["an empty object", {}],
    ["no client", { protocol }],
    ["an empty client", { protocol, client: "" }],
    ["no protocol", { client }],
    ["a version as text", { protocol: "2.0", client }],
    ["an old major version", { protocol: { major: 1, minor: 0 }, client }],
    ["a later major version", { protocol: { major: 3, minor: 0 }, client }],
    ["a later major version and a fallback", { protocol: { major: 3, minor: 0 }, fallback: protocol, client }],
    ["a fallback that is not the previous major", { protocol, fallback: { major: 0, minor: 9 }, client }],
    ["a later minor version", { protocol: { major: 2, minor: 9999 }, client }],
    ["a negative version", { protocol: { major: -2, minor: 0 }, client }],
    ["an extra field", { protocol, client, extra: 1 }],
  ])
    await daemon.http(`hello with ${step} as its parameters`, { headers: auth, body: hello(params) });

  // The other way in.
  for (const [step, options] of [
    ["an upgrade on another path", { path: "/other" }],
    ["an upgrade without a credential", { headers: {} }],
    ["an upgrade with a wrong credential", { headers: { authorization: "Bearer wrong" } }],
    [
      "an upgrade from a foreign origin",
      { headers: { authorization: auth.authorization, origin: "https://example.com" } },
    ],
    ["an upgrade with an unknown protocol", { protocols: ["chat"] }],
    [
      "an upgrade with a token as the protocol",
      { headers: {}, protocols: ["orrery.v1", `orrery.bearer.${daemon.token}`] },
    ],
  ]) {
    const socket = await daemon.socket(step, options);
    if (!socket) continue;
    await socket.request(1, "hello", { protocol, client });
    socket.drain(`${step}: its messages`);
    socket.close();
  }
}
