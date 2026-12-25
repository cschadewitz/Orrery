/** Authenticated private-daemon RPC client for the closed operator API. */
import { OrreryError } from "@orrery/core";
import {
  ProtocolFault,
  PROTOCOL_VERSION,
  linkedDaemonsOf,
  untargetedOperation,
  takesHostReader,
  OPERATOR_MAX_RESULT_BYTES,
  HOST_RESOURCE_LIMITS,
  ResponseMessageSchema,
  operatorCommandBytes,
} from "@orrery/protocol";
import {
  MCP_OPERATIONS,
  type AuthenticatedOperatorBackend,
  type McpInput,
  type McpOperation,
  type McpOutput,
} from "./contracts.js";

/** No owner-token discovery, redirect following, unauthenticated compatibility or raw RPC escape hatch. */
export class DaemonOperatorBackend implements AuthenticatedOperatorBackend {
  private readonly endpoint: URL;
  /** The daemon boot the last discovery was about, and whether it takes this host's protocol on that read. */
  private discovered: { instanceId: string; hostReader: boolean } | undefined;
  constructor(
    private readonly options: {
      endpoint: string;
      credential(): Promise<string>;
      fetch?: typeof fetch;
      timeoutMs?: number;
    },
  ) {
    try {
      this.endpoint = new URL(options.endpoint);
    } catch {
      throw new OrreryError("CONFIG_INVALID", "Invalid daemon endpoint");
    }
    const u = this.endpoint;
    if (
      u.username ||
      u.password ||
      u.search ||
      u.hash ||
      !["http:", "https:"].includes(u.protocol) ||
      (u.protocol === "http:" && !["localhost", "127.0.0.1", "[::1]"].includes(u.hostname))
    )
      throw new OrreryError(
        "CONFIG_INVALID",
        "Daemon URL must use HTTPS or literal loopback HTTP, without credentials, query or fragment",
      );
    if (u.pathname !== "/" && u.pathname !== "/rpc")
      throw new OrreryError("CONFIG_INVALID", "Daemon URL must address /rpc");
    u.pathname = "/rpc";
  }
  async call<K extends McpOperation>(operation: K, input: McpInput<K>): Promise<McpOutput<K>> {
    const spec = MCP_OPERATIONS[operation];
    if (!spec) throw new OrreryError("NOT_SUPPORTED", "Unknown operator operation");
    // The linked daemons are a projection of discovery (`list_daemons`), not a daemon method.
    if (operation === "daemons") return linkedDaemonsOf(await this.call("discover", {})) as McpOutput<K>;
    let credential: string;
    try {
      credential = await this.options.credential();
    } catch {
      throw new ProtocolFault("AUTH_INVALID", "Daemon credential could not be loaded");
    }
    if (!credential || /\s/.test(credential))
      throw new ProtocolFault("AUTH_REQUIRED", "A daemon credential is required");
    const id = crypto.randomUUID();
    // A method that takes no target is sent without the one the caller checked (`untargeted`).
    const targeted = untargetedOperation(operation) && "target" in input ? withoutTarget(input) : input;
    // A daemon that lists the method is told which protocol this host reads its snapshot in (#1819).
    const params =
      operation === "hostResources" &&
      "target" in input &&
      input.target.instanceId === this.discovered?.instanceId &&
      this.discovered.hostReader
        ? { ...targeted, protocol: PROTOCOL_VERSION }
        : targeted;
    const body = JSON.stringify({ kind: "request", id, method: spec.method, params });
    // The whole body, envelope included: 64 KiB, with room beside the spec for a command that carries one.
    const ceiling = operatorCommandBytes(operation);
    if (Buffer.byteLength(body) > ceiling)
      throw new ProtocolFault("PROTOCOL_MESSAGE", `Operator command exceeds ${ceiling / 1024} KiB`);
    // Do not validate resource parameters here: the daemon checks authority first.
    let response: Response;
    try {
      response = await (this.options.fetch ?? fetch)(this.endpoint, {
        method: "POST",
        redirect: "error",
        headers: { "Content-Type": "application/json", Authorization: `Bearer ${credential}` },
        body,
        signal: AbortSignal.timeout(this.options.timeoutMs ?? 15_000),
      });
    } catch {
      throw new OrreryError(
        "AGENT_TRANSPORT",
        "Daemon unavailable or response lost; inspect or retry the same admission key",
      );
    }
    if (response.status === 401) {
      await response.body?.cancel();
      throw new ProtocolFault("AUTH_INVALID", "Daemon credential is invalid or revoked");
    }
    if (response.status === 403) {
      await response.body?.cancel();
      throw new ProtocolFault("AUTH_FORBIDDEN", "Daemon operation is not authorized");
    }
    if (!response.ok) {
      await response.body?.cancel();
      throw new OrreryError("AGENT_TRANSPORT", "Daemon request failed");
    }
    const parsed = ResponseMessageSchema.safeParse(await readJson(response));
    if (!parsed.success || parsed.data.id !== id)
      throw new ProtocolFault("PROTOCOL_MESSAGE", "Invalid daemon response");
    if (!parsed.data.ok) {
      // Preserve stable code without echoing backend diagnostics, payloads, paths or secrets.
      throw new ProtocolFault("PROTOCOL_MESSAGE", "Orrery refused the operation", {
        backendCode: parsed.data.error.code,
      });
    }
    if (
      operation === "hostResources" &&
      Buffer.byteLength(JSON.stringify(parsed.data.result)) > HOST_RESOURCE_LIMITS.snapshotBytes
    )
      throw new ProtocolFault("PROTOCOL_MESSAGE", "Invalid or oversized resource observation");
    const result = spec.output.safeParse(parsed.data.result);
    if (!result.success) throw new ProtocolFault("PROTOCOL_MESSAGE", "Invalid operator response");
    if (
      operation === "hostResources" &&
      "daemonInstanceId" in result.data &&
      "target" in input &&
      result.data.daemonInstanceId !== input.target.instanceId
    )
      throw new OrreryError("RUN_STATE", "Resource target changed; discover again");
    if ("protocol" in result.data && result.data.protocol.major !== PROTOCOL_VERSION.major)
      throw new ProtocolFault("PROTOCOL_VERSION", "Unsupported daemon protocol major version");
    if (operation === "discover") {
      const discovery = result.data as McpOutput<"discover">;
      this.discovered = {
        instanceId: discovery.target.instanceId,
        hostReader: takesHostReader(discovery, MCP_OPERATIONS.hostResources.method),
      };
    }
    return result.data as McpOutput<K>;
  }
}
function withoutTarget(input: object): object {
  return Object.fromEntries(Object.entries(input).filter(([key]) => key !== "target"));
}
async function readJson(response: Response): Promise<unknown> {
  if (!response.body) throw new ProtocolFault("PROTOCOL_MESSAGE", "Empty daemon response");
  const reader = response.body.getReader();
  let size = 0;
  const chunks: Uint8Array[] = [];
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > OPERATOR_MAX_RESULT_BYTES)
        throw new ProtocolFault("PROTOCOL_MESSAGE", "Daemon response exceeds the operator byte limit");
      chunks.push(value);
    }
    return JSON.parse(Buffer.concat(chunks).toString("utf8")) as unknown;
  } catch {
    throw new ProtocolFault("PROTOCOL_MESSAGE", "Invalid or oversized daemon response");
  } finally {
    await reader.cancel().catch(() => undefined);
    reader.releaseLock();
  }
}
