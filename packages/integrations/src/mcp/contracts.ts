/** Shared production contracts; no adapter-local receipt or retry state. */
import type { z } from "zod";
import { OPERATOR_OPERATIONS } from "@orrery/protocol";

/**
 * Explicit private-daemon adapter endpoints. Each delegates to one shared application service.
 * The table is defined in `@orrery/protocol` (operator-tools.ts) beside the tool registry.
 */
export const MCP_OPERATIONS = OPERATOR_OPERATIONS;
export type McpOperation = keyof typeof MCP_OPERATIONS;
export type McpInput<K extends McpOperation> = z.input<(typeof MCP_OPERATIONS)[K]["input"]>;
export type McpOutput<K extends McpOperation> = z.output<(typeof MCP_OPERATIONS)[K]["output"]>;

/** Server-created authenticated path. Implementations recheck credentials/grants before diagnostics and effects. */
export interface AuthenticatedOperatorBackend {
  call<K extends McpOperation>(operation: K, input: McpInput<K>): Promise<McpOutput<K>>;
}
