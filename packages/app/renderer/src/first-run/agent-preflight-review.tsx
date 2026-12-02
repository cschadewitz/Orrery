/**
 * The reopening review's agent check (#386, #1370): one line per configured agent saying what
 * was found and the next step. It used to print five caption paragraphs per agent, three of
 * them constants ("Sign-in: unknown", "ACP: not checked", "Exact-command approval:
 * unsupported"); a line now says only what the look-up knows. Nothing here starts an agent.
 */
import type { JSX } from "react";
import type { FirstRunAgentCheck } from "../../../src/first-run-contract.js";
import { Text } from "../ui/index.js";

/** What the look-up found, and what to do about it, in one sentence. */
export function agentCheckLine(check: FirstRunAgentCheck): string {
  switch (check.state) {
    case "handshake-required":
      return "Found. Executable file observed; Test connection on Agents checks that it starts.";
    case "missing":
      return "Not found. Executable missing from the app PATH: in Configuration, set its command to an absolute path, save, then review again. Setup installs nothing.";
    case "architecture":
      return "Found, but built for another processor. Choose a build for this computer in Configuration, save, then review again.";
    case "unavailable":
      return "Something is there that could not be read as a program. Check the command's path and file access, save, then review again.";
  }
}

export function AgentPreflightReview({ checks }: { checks: readonly FirstRunAgentCheck[] }): JSX.Element {
  return (
    <>
      {checks.length === 0 ? (
        <Text style="caption">No local agents configured. The harmless sample needs no provider.</Text>
      ) : (
        <ul className="orca-first-run__checks">
          {checks.map((check) => (
            <li key={check.agentId} data-agent-check={check.state}>
              <Text style="mono-id">{check.agentId}</Text> <Text style="caption">{agentCheckLine(check)}</Text>
            </li>
          ))}
        </ul>
      )}
      <Text style="caption">
        No agent was started. Binding here only keeps the configuration for reopening; sign-in and the rest of an
        agent&apos;s setup are on Agents.
      </Text>
    </>
  );
}
