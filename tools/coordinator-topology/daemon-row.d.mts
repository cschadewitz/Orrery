/** Types for daemon-row.mjs, for the TypeScript tests that use it. */
export const READ_ONLY_INVENTORY: readonly string[];
export const REQUIRED_READ_TOOLS: readonly string[];
export function assessTools(tools: unknown): { readOnly: boolean; problem: string };
export function daemonRow(text: string, remoteId: string): string;
