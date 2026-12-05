/**
 * The reopening review's agent check (#386, #1370): one line per configured agent saying what
 * was found and the next step. It used to print five caption paragraphs per agent, three of
 * them constants ("Sign-in: unknown", "ACP: not checked", "Exact-command approval:
 * unsupported"); a line now says only what the look-up knows. Nothing here starts an agent.
 *
 * The experimental drivers add their own notes under the line: the Claude Agent SDK route says
 * whose sign-in and subscription it uses (#1131), and the Codex app-server route shows its pin
 * check and what it does not cover (#1066, #1167). On Windows the SDK route is unsupported, and
 * its line is only the way out.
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
      return "Not found. Executable missing from the app PATH: in Settings, set its command to an absolute path, save, then review again. Setup installs nothing.";
    case "architecture":
      return "Found, but built for another processor. Choose a build for this computer in Settings, save, then review again.";
    case "unavailable":
      return "Something is there that could not be read as a program. Check the command's path and file access, save, then review again.";
    case "unsupported":
      return "This agent's driver does not run on this computer: Claude through the Claude Agent SDK is not available on Windows, and Orrery refuses it before starting anything. Use the ACP route (claude-agent-acp) here instead: in Settings, remove driver: claude-agent-sdk and set the command to the adapter, save, then review again.";
  }
}

/** The experimental drivers' own notes; the other routes have none here. */
const routeNote: Partial<Record<FirstRunAgentCheck["evidence"]["configuredRoute"], string>> = {
  "claude-agent-sdk-candidate":
    "Configured for Claude through the Claude Agent SDK (experimental). It runs your own claude with your own sign-in: bring your own Claude subscription or API key, one subscription per person. Orrery never signs you in; sign in with `claude auth login` yourself. Orrery checks the sign-in when a session opens, not here. Work through the SDK draws from your plan's usage limits. See docs/agents/claude-agent-sdk.md.",
  "codex-app-server-candidate":
    "Configured with driver: codex-app-server, an experimental route that is off by default and not the default way to run Codex. With the codex-app-server experimental feature turned on (a daemon restart applies it), Orrery opens it on this computer only, never on an SSH or other host, and only on the native codex binary of a version Orrery pinned. It claims no support tier and is not a guard. Sign in with `codex login` yourself; this review neither checks the sign-in nor starts Codex. See docs/agents/codex-app-server.md.",
};

const pinText = (pin: NonNullable<FirstRunAgentCheck["evidence"]["codexPin"]>): string =>
  pin.state === "pinned"
    ? `Its bytes match Codex ${pin.version}, a build Orrery pinned for this platform. That is not a check that it runs, or that you are signed in.`
    : pin.state === "unpinned"
      ? "Its bytes are not a Codex build Orrery pinned for this platform, so Orrery will not start it. An npm install's codex command is a Node script; point the command at the native codex binary of a pinned version."
      : pin.state === "no-platform-pin"
        ? "Orrery pinned no Codex build for this platform, so it will not start Codex with this driver here. Its bytes were not hashed."
        : "Its bytes could not be read to the end within the check's size and time limits, or changed while being read, so whether it is a pinned Codex build is unknown, and Orrery will not start it.";

/** What the experimental Codex app-server driver does not cover, shown before anyone relies on it (#1066, #1167). */
function CodexAppServerCaveats({ pin }: { pin: FirstRunAgentCheck["evidence"]["codexPin"] }): JSX.Element {
  return (
    <>
      {pin && <Text style="caption">Codex pin: {pinText(pin)}</Text>}
      <Text style="caption">
        Experimental. Codex decides which commands run inside its own sandbox without asking, so Orrery's rules are never
        consulted for those. A command Orrery allows can still connect to programs on this machine (a unix socket, a local
        port or a named pipe) and make something happen that no rule decided; Orrery has not verified that Codex's sandbox
        prevents this. Orrery's pre-tool hook on this driver is for developers and tests only, and keeps Codex's hook
        runner, which lets a call through when the hook fails. Cancelling a turn does not prove a running command
        stopped: Orrery says when it could not confirm that, and then takes no further prompt on the session.
      </Text>
    </>
  );
}

export function AgentPreflightReview({ checks }: { checks: readonly FirstRunAgentCheck[] }): JSX.Element {
  return (
    <>
      {checks.length === 0 ? (
        <Text style="caption">No local agents configured. The harmless sample needs no provider.</Text>
      ) : (
        <ul className="orrery-first-run__checks">
          {checks.map((check) => {
            const note = routeNote[check.evidence.configuredRoute];
            return (
              <li key={check.agentId} data-agent-check={check.state}>
                <Text style="mono-id">{check.agentId}</Text> <Text style="caption">{agentCheckLine(check)}</Text>
                {/* An unsupported route has no sign-in or setup to suggest: only the way out. */}
                {check.state !== "unsupported" && note && <Text style="caption">{note}</Text>}
                {check.state !== "unsupported" && check.evidence.configuredRoute === "codex-app-server-candidate" && (
                  <CodexAppServerCaveats pin={check.evidence.codexPin} />
                )}
              </li>
            );
          })}
        </ul>
      )}
      <Text style="caption">
        No agent was started. Binding here only keeps the configuration for reopening; sign-in and the rest of an
        agent&apos;s setup are on Agents.
      </Text>
    </>
  );
}
