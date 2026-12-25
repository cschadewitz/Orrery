/** The first thing the Rust daemon has to do: answer on a store the TypeScript wrote. */
export const about = "health, the handshake on both transports, and one run read";

const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };

export async function run(daemon) {
  await daemon.http("GET /health", { method: "GET", path: "/health" });
  await daemon.call("hello", HELLO);
  const socket = await daemon.socket("a socket", { protocols: ["orrery.v1"] });
  if (socket) {
    await socket.request(1, "hello", HELLO);
    socket.drain("hello over the socket");
    socket.close();
  }
  const { result } = await daemon.call("runs.list", {});
  for (const { id: runId } of result?.runs ?? []) await daemon.call("runs.get", { runId });
}
